//! Holds what clients and the service really say against the published
//! schema of the protocol.

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};

use axum::body::Bytes;
use axum::extract::Request;
use axum::http::{HeaderMap, HeaderValue};
use serde_json::Value;

/// One request with its answer.
pub struct Exchange {
    method: String,
    address: String,
    asked: Bytes,
    status: u16,
    kind: String,
    answer: Bytes,
}

pub type Seen = Arc<Mutex<Vec<Exchange>>>;

/// Passes every request on to the service at `to` and keeps those of the
/// protocol. It returns its own address.
pub fn watch(to: String) -> (String, Seen) {
    let seen = Seen::default();
    let kept = seen.clone();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    listener.set_nonblocking(true).unwrap();
    std::thread::spawn(move || {
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async move {
            let http = reqwest::Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .unwrap();
            let app = axum::Router::new().fallback(move |r: Request| {
                let (http, to, kept) = (http.clone(), to.clone(), kept.clone());
                async move { pass(http, &to, r, &kept).await }
            });
            let listener = tokio::net::TcpListener::from_std(listener).unwrap();
            axum::serve(listener, app).await.unwrap();
        });
    });
    (url, seen)
}

async fn pass(
    http: reqwest::Client,
    to: &str,
    r: Request,
    seen: &Seen,
) -> Result<(axum::http::StatusCode, HeaderMap, Bytes), axum::http::StatusCode> {
    let away = |_| axum::http::StatusCode::BAD_GATEWAY;
    let (head, body) = r.into_parts();
    let asked = axum::body::to_bytes(body, usize::MAX).await.unwrap();
    let address = head.uri.to_string();
    let sent = http
        .request(head.method.clone(), format!("{to}{address}"))
        .headers(head.headers)
        .body(asked.clone());
    let a = sent.send().await.map_err(away)?;
    let status = a.status();
    let mut headers = a.headers().clone();
    headers.remove("transfer-encoding");
    let answer = a.bytes().await.map_err(away)?;
    let text = |v: Option<&HeaderValue>| v.map_or("", |v| v.to_str().unwrap()).to_string();
    if address.starts_with("/v1/") {
        seen.lock().unwrap().push(Exchange {
            method: head.method.to_string().to_lowercase(),
            address,
            asked,
            status: status.as_u16(),
            kind: text(headers.get("content-type")),
            answer: answer.clone(),
        });
    }
    Ok((status, headers, answer))
}

/// The schema that the service publishes.
pub fn published() -> Value {
    serde_json::from_str(drive_protocol::SCHEMAS.last().unwrap().1).unwrap()
}

/// Whether the value has this form. A field that the schema does not name is
/// a fault here: a client or the service would say what nobody can look up.
pub fn check(doc: &Value, schema: &Value, v: &Value, at: &str) -> Result<(), String> {
    let Some(s) = schema.as_object() else {
        return Ok(());
    };
    for (word, rule) in s {
        let fail = |why: &str| Err(format!("{at}: {why}: {v}"));
        match word.as_str() {
            "description" | "title" | "default" | "format" => {}
            "$ref" => {
                let path = rule.as_str().unwrap().trim_start_matches('#');
                check(doc, doc.pointer(path).expect(path), v, at)?;
            }
            "type" => {
                let is = |t: &Value| match t.as_str().unwrap() {
                    "null" => v.is_null(),
                    "object" => v.is_object(),
                    "array" => v.is_array(),
                    "string" => v.is_string(),
                    "boolean" => v.is_boolean(),
                    "integer" => v.is_u64() || v.is_i64(),
                    "number" => v.is_number(),
                    other => panic!("the type {other}"),
                };
                if !rule
                    .as_array()
                    .map_or_else(|| is(rule), |a| a.iter().any(is))
                {
                    return fail("another type");
                }
            }
            "contentEncoding" => {
                if v.as_str()
                    .is_some_and(|t| drive_protocol::b64::decode(t).is_err())
                {
                    return fail("not base64");
                }
            }
            "minimum" | "maximum" => {
                let (Some(n), Some(limit)) = (v.as_f64(), rule.as_f64()) else {
                    continue;
                };
                if (word == "minimum" && n < limit) || (word == "maximum" && n > limit) {
                    return fail("out of bounds");
                }
            }
            "minItems" | "maxItems" => {
                let (Some(a), Some(limit)) = (v.as_array(), rule.as_u64()) else {
                    continue;
                };
                let n = a.len() as u64;
                if (word == "minItems" && n < limit) || (word == "maxItems" && n > limit) {
                    return fail("another number of items");
                }
            }
            "items" => {
                for (i, x) in v.as_array().into_iter().flatten().enumerate() {
                    check(doc, rule, x, &format!("{at}[{i}]"))?;
                }
            }
            "required" => {
                for name in rule.as_array().unwrap() {
                    let name = name.as_str().unwrap();
                    if v.as_object().is_some_and(|o| !o.contains_key(name)) {
                        return fail(&format!("lacks {name}"));
                    }
                }
            }
            "properties" => {
                let open = s.get("additionalProperties") == Some(&Value::Bool(true));
                for (name, x) in v.as_object().into_iter().flatten() {
                    match rule.get(name) {
                        Some(r) => check(doc, r, x, &format!("{at}.{name}"))?,
                        None if open => {}
                        None => return fail(&format!("{name} is not in the schema")),
                    }
                }
            }
            "additionalProperties" => assert!(rule.is_boolean(), "{rule}"),
            "anyOf" => {
                let all = rule.as_array().unwrap();
                let found = all.iter().map(|r| check(doc, r, v, at));
                found.reduce(|a, b| a.or(b)).unwrap()?;
            }
            other => panic!("the test does not know the word {other} of the schema"),
        }
    }
    Ok(())
}

/// The path of the schema that an address belongs to.
fn path_of<'a>(doc: &'a Value, method: &str, address: &str) -> Option<&'a str> {
    let path = address.split('?').next().unwrap();
    let parts: Vec<&str> = path.split('/').collect();
    let all = doc["paths"].as_object().unwrap();
    let mut fit: Vec<&str> = all
        .iter()
        .filter(|(p, methods)| {
            let want: Vec<&str> = p.split('/').collect();
            methods.get(method).is_some()
                && want.len() == parts.len()
                && want
                    .iter()
                    .zip(&parts)
                    .all(|(w, p)| w.starts_with('{') || w == p)
        })
        .map(|(p, _)| p.as_str())
        .collect();
    // A word in the path comes before a place for any value.
    fit.sort_by_key(|p| p.matches('{').count());
    fit.first().copied()
}

fn one(doc: &Value, x: &Exchange) -> Result<Option<String>, String> {
    let at = format!("{} {} ({})", x.method, x.address, x.status);
    let Some(path) = path_of(doc, &x.method, &x.address) else {
        return Err(format!("{at}: the schema has no such operation"));
    };
    let op = &doc["paths"][path][&x.method];
    let good = (200..300).contains(&x.status);
    let query = x.address.split_once('?').map_or("", |q| q.1);
    let asked: Vec<&str> = query
        .split('&')
        .filter(|p| !p.is_empty())
        .map(|p| p.split('=').next().unwrap())
        .collect();
    let named = op["parameters"].as_array().unwrap();
    let named = named.iter().filter(|p| p["in"] == "query");
    for p in named.clone() {
        let name = p["name"].as_str().unwrap();
        if p["required"] == true && !asked.contains(&name) {
            return Err(format!("{at}: the address lacks {name}"));
        }
    }
    for name in asked {
        if !named.clone().any(|p| p["name"] == name) {
            return Err(format!("{at}: {name} is not in the schema"));
        }
    }
    let json = |b: &Bytes| {
        serde_json::from_slice::<Value>(b)
            .map_err(|e| format!("{at}: a body that is not JSON: {e}"))
    };
    match &op["requestBody"]["content"] {
        _ if x.asked.is_empty() && op["requestBody"]["required"] != true => {}
        Value::Null => return Err(format!("{at}: a body that the schema does not name")),
        c if c.get("application/json").is_some() => {
            let schema = &c["application/json"]["schema"];
            check(doc, schema, &json(&x.asked)?, &format!("{at} request"))?;
        }
        _ => {}
    }
    let responses = &op["responses"];
    if !good {
        // An answer that says that nothing changed has no body.
        if x.status == 304 {
            return Ok(None);
        }
        let want = &responses["default"]["content"]["application/problem+json"]["schema"];
        if !x.kind.starts_with("application/problem+json") {
            return Err(format!("{at}: a refusal as {}", x.kind));
        }
        check(doc, want, &json(&x.answer)?, &format!("{at} refusal"))?;
        return Ok(None);
    }
    match responses["2XX"]["content"].get("application/json") {
        Some(c) => {
            if !x.kind.starts_with("application/json") {
                return Err(format!("{at}: an answer as {}", x.kind));
            }
            let empty = Value::Bool(true);
            let schema = c.get("schema").unwrap_or(&empty);
            check(doc, schema, &json(&x.answer)?, &format!("{at} answer"))?;
        }
        None if x.kind.starts_with("application/octet-stream") => {}
        // Nothing to say.
        None if x.status == 204 && x.answer.is_empty() => {}
        None => return Err(format!("{at}: bytes as {}", x.kind)),
    }
    Ok(Some(format!("{} {path}", x.method)))
}

/// Checks everything that was said, and returns the operations that ended
/// well.
pub fn hold_against(seen: &Seen) -> BTreeSet<String> {
    let doc = published();
    let (mut done, mut wrong) = (BTreeSet::new(), BTreeSet::new());
    for x in seen.lock().unwrap().iter() {
        match one(&doc, x) {
            Ok(op) => done.extend(op),
            Err(e) => {
                wrong.insert(e.chars().take(600).collect::<String>());
            }
        }
    }
    let first: Vec<&String> = wrong.iter().take(10).collect();
    assert!(first.is_empty(), "{} faults: {first:#?}", wrong.len());
    done
}
