//! The tests that show what a provider can do. The operator runs them beside
//! the running service: they write, read and delete only in a folder of their
//! own next to the archive, and keep a dated report for the owner devices.

use std::time::Duration;

use axum::http::{HeaderMap, Method, StatusCode};
use bytes::Bytes;
use drive_archive::Id;
use drive_protocol as wire;
use object_store::aws::{AwsAuthorizer, AwsCredential};
use object_store::client::{HttpRequest, HttpRequestBody};
use sha2::{Digest as _, Sha256};
use sqlx::PgPool;

use crate::config::{Config, Target};
use crate::storage::{self, StorageAdapter, StorageError, Written};

/// The folder beside `archive/` that belongs to the tests.
const FOLDER: &str = "contract-test";
/// The keys below look like those of objects.
const KEYS: &str = "archive/objects/contract-test";

pub const CONDITIONAL_WRITES: &str = "conditional writes";

type Res<T> = Result<T, String>;

/// What one test found, with a word for the person.
struct Found(bool, Option<String>);

fn yes() -> Res<Found> {
    Ok(Found(true, None))
}

fn no(why: impl Into<String>) -> Res<Found> {
    Ok(Found(false, Some(why.into())))
}

/// Requests of the protocol that the adapter does not send.
struct Raw {
    http: reqwest::Client,
    bucket: String,
    prefix: String,
    region: String,
    credential: AwsCredential,
}

struct Answer {
    status: StatusCode,
    headers: HeaderMap,
    body: Bytes,
}

impl Answer {
    fn version(&self) -> Option<String> {
        let v = self.headers.get("x-amz-version-id")?.to_str().ok()?;
        (v != "null").then(|| v.to_string())
    }

    fn unexpected<T>(&self, what: &str) -> Res<T> {
        Err(format!("{what}: status {}", self.status))
    }
}

/// A value in a query, as the signature wants it.
fn encoded(text: &str) -> String {
    text.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

fn tags<'a>(xml: &'a str, name: &str) -> Vec<&'a str> {
    let (open, close) = (format!("<{name}>"), format!("</{name}>"));
    xml.split(&open)
        .skip(1)
        .filter_map(|p| p.split_once(&close).map(|x| x.0))
        .collect()
}

impl Raw {
    fn object(&self, key: &str) -> String {
        format!("{}/{}/{key}", self.bucket, self.prefix)
    }

    /// Signs a request; `said` is the digest that it claims for its body.
    fn signed(
        &self,
        method: Method,
        url: &str,
        extra: &[(&'static str, &str)],
        said: &[u8],
        secret: Option<&str>,
    ) -> Res<reqwest::RequestBuilder> {
        let mut r = HttpRequest::new(HttpRequestBody::empty());
        *r.method_mut() = method.clone();
        *r.uri_mut() = url.parse().map_err(|e| format!("{url}: {e}"))?;
        for (name, value) in extra {
            let value = value.parse().map_err(|_| format!("the header {name}"))?;
            r.headers_mut().insert(*name, value);
        }
        let credential = AwsCredential {
            key_id: self.credential.key_id.clone(),
            secret_key: secret.unwrap_or(&self.credential.secret_key).into(),
            token: None,
        };
        AwsAuthorizer::new(&credential, "s3", &self.region)
            .try_authorize(&mut r, Some(said))
            .map_err(|e| e.to_string())?;
        Ok(self.http.request(method, url).headers(r.headers().clone()))
    }

    async fn answer(&self, request: reqwest::RequestBuilder) -> Res<Answer> {
        // The text of an error names the address, which the report does not
        // need.
        let e = |e: reqwest::Error| e.without_url().to_string();
        let r = request.send().await.map_err(e)?;
        Ok(Answer {
            status: r.status(),
            headers: r.headers().clone(),
            body: r.bytes().await.map_err(e)?,
        })
    }

    async fn get(&self, url: &str) -> Res<Answer> {
        let r = self.signed(Method::GET, url, &[], &Sha256::digest([]), None)?;
        self.answer(r).await
    }

    async fn put(&self, key: &str, bytes: &[u8], extra: &[(&'static str, &str)]) -> Res<Answer> {
        let said = Sha256::digest(bytes);
        let r = self.signed(Method::PUT, &self.object(key), extra, &said, None)?;
        self.answer(r.body(bytes.to_vec())).await
    }

    /// Sends a body in pieces and stops after `parts` of them, while the
    /// request announces all.
    async fn stream(&self, key: &str, pieces: &[Bytes], parts: usize) -> Res<Answer> {
        let whole: Vec<u8> = pieces.concat();
        let said = Sha256::digest(&whole);
        let mut send: Vec<std::io::Result<Bytes>> =
            pieces.iter().take(parts).cloned().map(Ok).collect();
        if parts < pieces.len() {
            send.push(Err(std::io::Error::other("the test stops here")));
        }
        let r = self
            .signed(Method::PUT, &self.object(key), &[], &said, None)?
            .header("content-length", whole.len())
            .body(reqwest::Body::wrap_stream(futures::stream::iter(send)));
        self.answer(r).await
    }
}

struct Run {
    adapter: storage::Marked,
    raw: Option<Raw>,
    /// Every key that a test may have written.
    keys: std::sync::Mutex<Vec<String>>,
    /// Versions that a deletion without a version leaves.
    versions: std::sync::Mutex<Vec<(String, String)>>,
}

fn words(e: StorageError) -> String {
    e.to_string()
}

fn bytes(len: usize, seed: u8) -> Bytes {
    (0..len)
        .map(|i| (i as u32).wrapping_mul(2_654_435_761).to_be_bytes()[0] ^ seed)
        .collect::<Vec<u8>>()
        .into()
}

impl Run {
    fn at(&self) -> &dyn StorageAdapter {
        self.adapter.bare()
    }

    fn key(&self, name: &str) -> String {
        let key = format!("{KEYS}/{name}");
        let mut keys = self.keys.lock().expect("keys");
        if !keys.contains(&key) {
            keys.push(key.clone());
        }
        key
    }

    async fn stored(&self, key: &str) -> Res<Option<Bytes>> {
        self.at().read(key, 1 << 24).await.map_err(words)
    }

    async fn lengths(&self) -> Res<Found> {
        let pieces: Vec<Bytes> = (0..8).map(|i| bytes(40_000, i)).collect();
        let whole: Bytes = pieces.concat().into();
        let key = self.key("streamed");
        let Some(raw) = &self.raw else {
            self.at()
                .write_new(&key, whole.clone())
                .await
                .map_err(words)?;
            return match self.stored(&key).await? {
                Some(b) if b == whole => yes(),
                _ => no("an object did not come back as it was written"),
            };
        };
        let r = raw.stream(&key, &pieces, pieces.len()).await?;
        if !r.status.is_success() || self.stored(&key).await?.as_ref() != Some(&whole) {
            return no(format!("a streamed body is not kept: status {}", r.status));
        }
        // A sender that stops leaves nothing behind.
        let cut = self.key("cut");
        if let Ok(r) = raw.stream(&cut, &pieces, 3).await {
            if r.status.is_success() {
                return no("a body that is shorter than announced is accepted");
            }
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
        match self.stored(&cut).await? {
            None => yes(),
            Some(_) => no("a part of a body that broke off is kept"),
        }
    }

    async fn checksums(&self) -> Res<Found> {
        let Some(raw) = &self.raw else {
            return no("a disk checks nothing; the service reads every write back");
        };
        let key = self.key("checksum");
        let r = raw
            .signed(
                Method::PUT,
                &raw.object(&key),
                &[],
                &Sha256::digest(b"other bytes"),
                None,
            )?
            .body(vec![7u8; 5000]);
        let r = raw.answer(r).await?;
        match (r.status.is_success(), self.stored(&key).await?) {
            (false, None) if r.status.is_client_error() => yes(),
            (false, None) => r.unexpected("a body with a wrong checksum"),
            _ => no("a body that differs from its checksum is kept"),
        }
    }

    async fn ranges(&self) -> Res<Found> {
        let key = self.key("range");
        let all = bytes(100_000, 1);
        self.at()
            .write_new(&key, all.clone())
            .await
            .map_err(words)?;
        for (from, to) in [(0, 1), (30_001, 70_000), (99_999, 100_000)] {
            let r = self.at().range_read(&key, from..to, None).await;
            if r.map_err(words)? != all.slice(from as usize..to as usize) {
                return no("a range gives other bytes");
            }
        }
        match self.at().range_read(&key, 200_000..200_010, None).await {
            Err(StorageError::InvalidRange) => yes(),
            Err(e) => no(format!("a range outside an object: {e}")),
            Ok(_) => no("a range outside an object gives an answer"),
        }
    }

    async fn pages(&self) -> Res<Found> {
        let mut want = Vec::new();
        for i in 0..5 {
            let key = self.key(&format!("pages/{i}"));
            self.at()
                .write_new(&key, bytes(10, i))
                .await
                .map_err(words)?;
            want.push(key);
        }
        let folder = format!("{KEYS}/pages/");
        let mut got: Vec<String> = Vec::new();
        while got.len() < 20 {
            let after = got.last().map(String::as_str);
            let page = self.at().list_for_recovery(&folder, after, 2).await;
            let page = page.map_err(words)?;
            if page.is_empty() {
                break;
            }
            got.extend(page);
        }
        if got != want {
            return no("a list in pages differs from what was written");
        }
        let Some(raw) = &self.raw else { return yes() };
        // The same with the pages of the provider itself.
        let (mut got, mut token) = (Vec::new(), String::new());
        for _ in 0..10 {
            let mut query = String::new();
            if !token.is_empty() {
                query = format!("continuation-token={}&", encoded(&token));
            }
            let prefix = encoded(&format!("{}/{folder}", raw.prefix));
            query += &format!("list-type=2&max-keys=2&prefix={prefix}");
            let r = raw.get(&format!("{}?{query}", raw.bucket)).await?;
            if !r.status.is_success() {
                return r.unexpected("a list");
            }
            let xml = String::from_utf8_lossy(&r.body).into_owned();
            let page = tags(&xml, "Key");
            if page.len() > 2 {
                return no("a page is larger than asked");
            }
            let strip = format!("{}/", raw.prefix);
            got.extend(
                page.iter()
                    .map(|k| k.strip_prefix(&strip).unwrap_or(k).to_string()),
            );
            match tags(&xml, "NextContinuationToken").first() {
                Some(t) => token = t.replace("&quot;", "\"").replace("&amp;", "&"),
                None => break,
            }
        }
        if got == want {
            yes()
        } else {
            no("the pages of the provider leave out or repeat objects")
        }
    }

    async fn read_after_write(&self) -> Res<Found> {
        for i in 0..5 {
            let key = self.key(&format!("fresh/{i}"));
            // Asked before it is there: an answer from before may not stay.
            self.at().stat(&key).await.map_err(words)?;
            let data = bytes(2000, i);
            self.at()
                .write_new(&key, data.clone())
                .await
                .map_err(words)?;
            if self.stored(&key).await? != Some(data) {
                return no("an object is not there at once after its write");
            }
            let listed = self
                .at()
                .list_for_recovery(&format!("{KEYS}/fresh/"), None, 100)
                .await
                .map_err(words)?;
            if !listed.contains(&key) {
                return no("a list lacks an object that was just written");
            }
            self.at()
                .delete_exact_replica(&key, None)
                .await
                .map_err(words)?;
            if self.at().stat(&key).await.map_err(words)?.is_some() {
                return no("an object still shows after its deletion");
            }
        }
        yes()
    }

    async fn after_timeout(&self) -> Res<Found> {
        let data = bytes(300_000, 9);
        for (i, wait) in [1, 4, 15, 40, 120].into_iter().enumerate() {
            let key = self.key(&format!("timeout/{i}"));
            let write = self.at().write_new(&key, data.clone());
            let _ = tokio::time::timeout(Duration::from_millis(wait), write).await;
            // Whole or not there, and once there it stays.
            let mut there = false;
            for _ in 0..8 {
                match self.stored(&key).await? {
                    Some(b) if b == data => there = true,
                    Some(_) => return no("a part of an object shows after a timeout"),
                    None if there => return no("an object went away again after a timeout"),
                    None => {}
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            self.at()
                .write_new(&key, data.clone())
                .await
                .map_err(words)?;
            if self.stored(&key).await?.as_ref() != Some(&data) {
                return no("a write after a timeout does not settle it");
            }
        }
        yes()
    }

    async fn errors(&self) -> Res<Found> {
        let missing = self.key("missing");
        if self.at().stat(&missing).await.map_err(words)?.is_some()
            || self.stored(&missing).await?.is_some()
        {
            return no("an object that nobody wrote is there");
        }
        let key = self.key("taken");
        let write = |seed| self.at().write_new(&key, bytes(100, seed));
        write(1).await.map_err(words)?;
        if !matches!(write(1).await, Ok(Written::Existing | Written::Created)) {
            return no("the same bytes again are an error");
        }
        if !matches!(write(2).await, Err(StorageError::Conflict(_))) {
            return no("other bytes under a key that is taken are no conflict");
        }
        if let Some(raw) = &self.raw {
            // An outage of the credentials must not look like a missing object.
            let url = raw.object(&key);
            let r = raw.signed(Method::GET, &url, &[], &Sha256::digest([]), Some("wrong"))?;
            let r = raw.answer(r).await?;
            if r.status != StatusCode::FORBIDDEN && r.status != StatusCode::UNAUTHORIZED {
                return no(format!("a wrong secret gives the status {}", r.status));
            }
        }
        yes()
    }

    async fn versions(&self) -> Res<Found> {
        let Some(raw) = &self.raw else {
            return no("a directory keeps no versions");
        };
        let key = self.key("version");
        let (first, second) = (
            raw.put(&key, b"1", &[]).await?,
            raw.put(&key, b"2", &[]).await?,
        );
        for v in [&first, &second].into_iter().filter_map(Answer::version) {
            self.versions
                .lock()
                .expect("versions")
                .push((key.clone(), v));
        }
        let Some(v) = first.version() else {
            return no("the bucket keeps no versions");
        };
        let r = raw
            .get(&format!("{}?versionId={}", raw.object(&key), encoded(&v)))
            .await?;
        if r.status.is_success() && r.body.as_ref() == b"1" {
            yes()
        } else {
            no("a version cannot be read by its identifier")
        }
    }

    async fn conditional(&self) -> Res<Found> {
        let key = self.key("conditional");
        let Some(raw) = &self.raw else {
            self.at()
                .write_new(&key, bytes(10, 1))
                .await
                .map_err(words)?;
            return match self.at().write_new(&key, bytes(10, 2)).await {
                Err(StorageError::Conflict(_)) => yes(),
                _ => no("a file in place is replaced"),
            };
        };
        let only = [("if-none-match", "*")];
        // Several at once: exactly one may win.
        let all: Vec<Bytes> = (0..4).map(|i| bytes(2000, i)).collect();
        let sent = futures::future::join_all(all.iter().map(|b| raw.put(&key, b, &only))).await;
        let mut won = Vec::new();
        for (r, b) in sent.into_iter().zip(&all) {
            let r = r?;
            if r.status.is_success() {
                won.push(b.clone());
            } else if r.status == StatusCode::NOT_IMPLEMENTED {
                return no("the provider does not know them");
            }
        }
        let late = raw.put(&key, b"late", &only).await?;
        let kept = self.stored(&key).await?;
        if late.status.is_success() || won.len() > 1 {
            return no("a write to a key that is taken is accepted");
        }
        if won.len() == 1 && kept == won.pop() && late.status == StatusCode::PRECONDITION_FAILED {
            return yes();
        }
        late.unexpected("a write to a key that is taken")
    }

    async fn cors(&self) -> Res<Found> {
        let Some(raw) = &self.raw else {
            return no("a directory has no address");
        };
        let origin = "https://contract-test.invalid";
        let r = raw
            .http
            .request(Method::OPTIONS, raw.object(&self.key("cors")))
            .header("origin", origin)
            .header("access-control-request-method", "PUT");
        let r = raw.answer(r).await?;
        if r.status.is_success() && r.headers.contains_key("access-control-allow-origin") {
            yes()
        } else {
            no("the bucket lets no web page in; the service does not need it")
        }
    }

    async fn retention(&self) -> Res<Found> {
        let Some(raw) = &self.raw else {
            return no("a directory has none");
        };
        let r = raw.get(&format!("{}?object-lock=", raw.bucket)).await?;
        let text = String::from_utf8_lossy(&r.body);
        if r.status.is_success() && tags(&text, "ObjectLockEnabled").first() == Some(&"Enabled") {
            // Trying it would leave an object that nobody can delete.
            Ok(Found(
                true,
                Some("read from the settings of the bucket, not tried".into()),
            ))
        } else if r.status == StatusCode::NOT_FOUND || r.status == StatusCode::NOT_IMPLEMENTED {
            no("the bucket has no object lock")
        } else {
            r.unexpected("the settings of the bucket")
        }
    }

    async fn deletion(&self) -> Res<Found> {
        // The second key starts with the first one.
        let (gone, stays) = (self.key("delete"), self.key("delete-not"));
        let mut old = None;
        for key in [&gone, &stays] {
            if let Some(raw) = &self.raw {
                let r = raw.put(key, b"bytes", &[]).await?;
                if !r.status.is_success() {
                    return r.unexpected("a write");
                }
                if let Some(v) = r.version() {
                    self.versions
                        .lock()
                        .expect("versions")
                        .push((key.clone(), v.clone()));
                    old.get_or_insert(v);
                }
            } else {
                let b = Bytes::from_static(b"bytes");
                self.at().write_new(key, b).await.map_err(words)?;
            }
        }
        self.at()
            .delete_exact_replica(&gone, None)
            .await
            .map_err(words)?;
        if self.stored(&gone).await?.is_some() {
            return no("a deleted object is still there");
        }
        if self.stored(&stays).await?.is_none() {
            return no("the deletion of one object took another");
        }
        if let (Some(raw), Some(v)) = (&self.raw, old) {
            let url = format!("{}?versionId={}", raw.object(&gone), encoded(&v));
            if raw.get(&url).await?.status.is_success() {
                return no("the bucket keeps a deleted object as an older version");
            }
        }
        yes()
    }

    /// Removes everything that the tests wrote.
    async fn clean(&self, root: Option<&std::path::Path>) -> Res<()> {
        let mut first_error = None;
        if let Some(raw) = &self.raw {
            let versions = std::mem::take(&mut *self.versions.lock().expect("versions"));
            for (key, v) in versions {
                let url = format!("{}?versionId={}", raw.object(&key), encoded(&v));
                let r = raw.signed(Method::DELETE, &url, &[], &Sha256::digest([]), None)?;
                if let Err(e) = raw.answer(r).await {
                    first_error.get_or_insert(e);
                }
            }
        }
        let keys = self.keys.lock().expect("keys").clone();
        for key in keys {
            let there = self.at().stat(&key).await;
            let r = match there {
                Ok(None) => Ok(()),
                Ok(Some(_)) => self.at().delete_exact_replica(&key, None).await,
                Err(e) => Err(e),
            };
            if let Err(e) = r {
                first_error.get_or_insert(words(e));
            }
        }
        if let Some(root) = root {
            if let Err(e) = std::fs::remove_dir_all(root) {
                first_error.get_or_insert(e.to_string());
            }
            // Another run may use the folder above.
            let _ = root.parent().map(std::fs::remove_dir);
        }
        first_error.map_or(Ok(()), Err)
    }
}

fn below(prefix: &str, id: &str) -> String {
    format!("{prefix}/{FOLDER}/{id}")
        .trim_start_matches('/')
        .to_string()
}

/// Runs every test at a target and returns the report. Nothing outside the
/// folder of the tests is read or written.
pub async fn test(target: &Target) -> Res<wire::TargetReport> {
    let id = Id::random().hex();
    let mut target = target.clone();
    let mut conditional_set = false;
    let (mut raw, mut folder) = (None, None);
    match &mut target {
        Target::ServerLocal { root, .. } => {
            if !root.is_dir() {
                return Err(format!(
                    "{} is no folder; is the disk mounted?",
                    root.display()
                ));
            }
            *root = root.join(FOLDER).join(&id);
            folder = Some(root.clone());
        }
        Target::S3 {
            endpoint,
            region,
            bucket,
            prefix,
            access_key,
            secret_key,
            conditional_writes,
            ..
        } => {
            *prefix = below(prefix.trim_matches('/'), &id);
            conditional_set = *conditional_writes;
            raw = Some(Raw {
                http: reqwest::Client::builder()
                    .timeout(Duration::from_secs(60))
                    .redirect(reqwest::redirect::Policy::none())
                    .build()
                    .map_err(|e| e.to_string())?,
                bucket: format!("{}/{bucket}", endpoint.trim_end_matches('/')),
                prefix: prefix.clone(),
                region: region.clone(),
                credential: AwsCredential {
                    key_id: access_key.value()?,
                    secret_key: secret_key.value()?,
                    token: None,
                },
            });
        }
    }
    let run = Run {
        adapter: storage::open(&target)?,
        raw,
        keys: Default::default(),
        versions: Default::default(),
    };
    // A target that does not answer has no report.
    let missing = run.key("missing");
    run.at().stat(&missing).await.map_err(words)?;
    let found = [
        ("streaming lengths", true, run.lengths().await),
        ("content checksums", false, run.checksums().await),
        ("ranges", true, run.ranges().await),
        ("pagination", true, run.pages().await),
        ("read after write", true, run.read_after_write().await),
        (
            "visibility after a timeout",
            true,
            run.after_timeout().await,
        ),
        ("error mapping", true, run.errors().await),
        ("version identifiers", false, run.versions().await),
        (CONDITIONAL_WRITES, conditional_set, run.conditional().await),
        ("CORS", false, run.cors().await),
        ("retention", false, run.retention().await),
        ("exact deletion", true, run.deletion().await),
    ];
    if let Err(e) = run.clean(folder.as_deref()).await {
        eprintln!("the folder {FOLDER}/{id} could not be removed: {e}");
    }
    let flags = found
        .into_iter()
        .map(|(name, needed, r)| {
            let (result, note) = match r {
                Ok(Found(true, note)) => ("yes", note),
                Ok(Found(false, note)) => ("no", note),
                Err(e) => ("untested", Some(e)),
            };
            wire::TargetFlag {
                name: name.into(),
                result: result.into(),
                needed,
                note,
            }
        })
        .collect::<Vec<_>>();
    Ok(wire::TargetReport {
        at: crate::now(),
        service: crate::COMMIT.into(),
        fit: flags.iter().all(|f| !f.needed || f.result == "yes"),
        flags,
    })
}

/// Tests a target of the configuration and stores the report.
pub async fn run(config: &Config, id: &str) -> Res<wire::TargetReport> {
    let target = config
        .targets
        .iter()
        .find(|t| t.id() == id)
        .ok_or_else(|| format!("the configuration names no target {id}"))?;
    let db = crate::db::connect(&config.database.value()?).await?;
    let report = test(target).await?;
    sqlx::query(
        "INSERT INTO target_reports (target_id, place, report) VALUES ($1, $2, $3) \
         ON CONFLICT (target_id) DO UPDATE SET place = $2, report = $3",
    )
    .bind(id)
    .bind(storage::open(target)?.hint())
    .bind(serde_json::to_value(&report).map_err(|e| e.to_string())?)
    .execute(&db)
    .await
    .map_err(|e| e.to_string())?;
    Ok(report)
}

/// The last report of a target. One of another endpoint or bucket under the
/// same identifier says nothing about this one.
pub(crate) async fn report(
    db: &PgPool,
    target: &dyn StorageAdapter,
) -> Res<Option<wire::TargetReport>> {
    let kept: Option<serde_json::Value> =
        sqlx::query_scalar("SELECT report FROM target_reports WHERE target_id = $1 AND place = $2")
            .bind(target.target_id())
            .bind(target.hint())
            .fetch_optional(db)
            .await
            .map_err(|e| e.to_string())?;
    // A report of a later service that this one does not know is none.
    Ok(kept.and_then(|r| serde_json::from_value(r).ok()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};

    /// Keeps what it gets without a look at conditions, checksums or ranges,
    /// and refuses lists and deletions.
    async fn careless() -> String {
        let kept: Arc<Mutex<HashMap<String, Bytes>>> = Default::default();
        let app = axum::Router::new().fallback(
            move |method: Method, uri: axum::http::Uri, body: Bytes| {
                let mut kept = kept.lock().unwrap();
                let (key, listing) = (uri.path().to_string(), uri.query().is_some());
                let r = match (method.as_str(), kept.get(&key)) {
                    ("PUT", _) => {
                        kept.insert(key, body);
                        (StatusCode::OK, Bytes::new())
                    }
                    ("GET" | "HEAD", Some(b)) if !listing => (StatusCode::OK, b.clone()),
                    ("GET" | "HEAD", None) if !listing => (StatusCode::NOT_FOUND, Bytes::new()),
                    _ => (StatusCode::BAD_REQUEST, Bytes::new()),
                };
                let headers = [
                    ("etag", "x"),
                    ("last-modified", "Thu, 01 Jan 2026 00:00:00 GMT"),
                ];
                async move { (r.0, headers, r.1) }
            },
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        format!("http://{addr}")
    }

    #[tokio::test]
    async fn a_careless_provider_is_found_out() {
        let target: Target = toml::from_str(&format!(
            "kind = \"s3\"\nid = \"t\"\nendpoint = \"{}\"\nregion = \"r\"\nbucket = \"b\"\n\
             prefix = \"\"\naccess_key = \"a\"\nsecret_key = \"s\"\nconditional_writes = true\n",
            careless().await
        ))
        .unwrap();
        let r = test(&target).await.unwrap();
        assert!(!r.fit);
        let result = |name: &str| {
            let f = r.flags.iter().find(|f| f.name == name).unwrap();
            (f.result.as_str(), f.needed)
        };
        assert_eq!(result("content checksums"), ("no", false));
        assert_eq!(result(CONDITIONAL_WRITES), ("no", true));
        assert_eq!(result("error mapping"), ("no", true));
        assert_ne!(result("ranges").0, "yes");
        // What broke off is not called a pass, and not a finding either.
        assert_eq!(result("pagination"), ("untested", true));
        assert_eq!(result("retention"), ("untested", false));
    }
}
