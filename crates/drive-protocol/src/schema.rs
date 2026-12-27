//! Makes the schema of the current protocol version from the wire types and
//! compares it with the published file. `DRIVE_WRITE_SCHEMA=1` writes it.

use std::borrow::Cow;

use schemars::generate::{SchemaGenerator, SchemaSettings};
use schemars::{json_schema, JsonSchema, Schema};
use serde_json::{json, Map, Value};

use crate::account::*;
use crate::*;

/// Bytes inside JSON.
pub struct Base64;

impl JsonSchema for Base64 {
    fn schema_name() -> Cow<'static, str> {
        "Base64".into()
    }

    fn inline_schema() -> bool {
        true
    }

    fn json_schema(_: &mut SchemaGenerator) -> Schema {
        json_schema!({ "type": "string", "contentEncoding": "base64" })
    }
}

/// What a body holds.
trait Body {
    fn content(g: &mut SchemaGenerator) -> Option<Value>;
}

struct Nothing;
/// Ciphertext.
struct Raw;
struct AnyJson;
struct Of<T>(std::marker::PhantomData<T>);

impl Body for Nothing {
    fn content(_: &mut SchemaGenerator) -> Option<Value> {
        None
    }
}

impl Body for Raw {
    fn content(_: &mut SchemaGenerator) -> Option<Value> {
        Some(json!({ "application/octet-stream": {} }))
    }
}

impl Body for AnyJson {
    fn content(_: &mut SchemaGenerator) -> Option<Value> {
        Some(json!({ "application/json": {} }))
    }
}

impl<T: JsonSchema> Body for Of<T> {
    fn content(g: &mut SchemaGenerator) -> Option<Value> {
        Some(json!({ "application/json": { "schema": g.subschema_for::<T>() } }))
    }
}

struct Document {
    generator: SchemaGenerator,
    paths: Map<String, Value>,
}

impl Document {
    fn add<Q: JsonSchema, A: Body, R: Body>(&mut self, method: &str, path: &str, what: &str) {
        let g = &mut self.generator;
        let mut parameters: Vec<Value> = path
            .split('/')
            .filter_map(|p| p.strip_prefix('{')?.strip_suffix('}'))
            .map(|name| {
                json!({ "name": name, "in": "path", "required": true, "schema": { "type": "string" } })
            })
            .collect();
        let query = Q::json_schema(g);
        let required = query.get("required").cloned().unwrap_or(json!([]));
        let named = query.get("properties").and_then(Value::as_object);
        for (name, schema) in named.into_iter().flatten() {
            let required = required
                .as_array()
                .is_some_and(|r| r.contains(&json!(name)));
            parameters.push(
                json!({ "name": name, "in": "query", "required": required, "schema": schema }),
            );
        }
        let mut answer = json!({ "description": "Done." });
        if let Some(content) = R::content(g) {
            answer["content"] = content;
        }
        let problem = Of::<ProblemBody>::content(g).unwrap();
        let mut operation = json!({
            "summary": what,
            "parameters": parameters,
            "responses": {
                "2XX": answer,
                "default": {
                    "description": "A refusal with its code.",
                    "content": { "application/problem+json": problem["application/json"] },
                },
            },
        });
        if ["/protocol", "/client-config", "/schema"].contains(&path) {
            operation["security"] = json!([]);
        }
        if let Some(content) = A::content(g) {
            // An operation that needs nothing from its body takes any.
            let required = content["application/json"] != json!({});
            operation["requestBody"] = json!({ "required": required, "content": content });
        }
        let at = self.paths.entry(format!("{PREFIX}{path}"));
        at.or_insert_with(|| json!({}))[method] = operation;
    }
}

fn current() -> Value {
    let settings = SchemaSettings::draft2020_12().with(|s| {
        s.definitions_path = "/components/schemas".into();
        s.meta_schema = None;
    });
    let mut d = Document {
        generator: settings.into_generator(),
        paths: Map::new(),
    };
    macro_rules! operations {
        ($($method:ident $path:literal $query:ty, $asked:ty => $answer:ty, $what:literal;)*) => {
            $(d.add::<$query, $asked, $answer>(stringify!($method), $path, $what);)*
        };
    }
    operations! {
        get "/protocol" (), Nothing => Of<ProtocolInfo>, "The protocol versions of the service";
        get "/client-config" (), Nothing => Of<ClientConfig>, "What a client needs before it signs in";
        get "/schema" (), Nothing => AnyJson, "This document";
        get "/storage" (), Nothing => Of<Storage>, "Where the service keeps vaults";
        post "/vaults" (), Of<CreateVault> => Of<CreatedVault>, "Create a vault";
        get "/vaults/{vault}/head" (), Nothing => Of<Head>, "The newest revisions";
        get "/vaults/{vault}/revisions" RevisionsQuery, Nothing => Of<RevisionsPage>, "Revisions in their order";
        post "/vaults/{vault}/records" (), Of<RecordsRequest> => Of<Records>, "The bootstrap record and manifests";
        post "/vaults/{vault}/reservations" (), Of<Reserve> => Of<Reserved>, "Reserve the next revision";
        post "/vaults/{vault}/commits" (), Of<Commit> => Of<CommitStatus>, "Publish a revision";
        get "/vaults/{vault}/commits/{operation}" (), Nothing => Of<CommitStatus>, "What became of a commit";
        get "/vaults/{vault}/coverage" (), Nothing => Of<Coverage>, "What each storage holds";
        post "/vaults/{vault}/coverage/confirmations" (), Of<ConfirmCoverage> => Of<Coverage>, "Tell what an independent check found";
        get "/vaults/{vault}/usage" (), Nothing => Of<Usage>, "The space that the vault uses";
        post "/vaults/{vault}/record-uploads" (), Of<PutRecord> => Of<RecordStored>, "Store a signed record";
        post "/vaults/{vault}/uploads" (), Of<StartUpload> => Of<UploadSessionInfo>, "Start an upload";
        put "/uploads/{session}/segments/{index}" SegmentQuery, Raw => Of<Receipt>, "Send a segment";
        get "/uploads/{session}/receipts" ReceiptsQuery, Nothing => Of<ReceiptsPage>, "Which segments are stored";
        post "/uploads/{session}/manifest" (), Of<PutManifest> => Of<ManifestReceipt>, "Store the manifest of an upload";
        post "/uploads/{session}/cancel" (), Of<CancelUpload> => Of<UploadSessionInfo>, "End an upload";
        put "/uploads/{session}/preview" (), Of<SidecarBytes> => Nothing, "Store the provisional preview of an open upload";
        delete "/uploads/{session}/preview" (), Nothing => Nothing, "Take the provisional preview back";
        get "/vaults/{vault}/pending-previews" (), Nothing => Of<Sidecars>, "The provisional previews of open uploads";
        get "/vaults/{vault}/objects/{object}" ReadQuery, Nothing => Raw, "Read an object";
        post "/pairings" (), Of<CreatePairing> => Of<PairingCreated>, "Ask for the pairing of a device";
        get "/pairings/{request}" (), Nothing => Of<PairingInfo>, "What became of a pairing";
        post "/pairings/{request}/decision" (), Of<DecidePairing> => Of<PairingDecided>, "Approve or refuse a pairing";
        get "/vaults/{vault}/pairings" (), Nothing => Of<Pairings>, "Pairings that wait";
        get "/vaults/{vault}/devices" (), Nothing => Of<Devices>, "The devices of the vault";
        get "/vaults/{vault}/envelopes" (), Nothing => Of<Envelopes>, "Key envelopes of this device";
        post "/vaults/{vault}/envelopes" (), Of<Envelopes> => Of<EnvelopesStored>, "Store key envelopes for devices";
        get "/vaults/{vault}/key-envelopes" EnvelopesQuery, Nothing => Of<KeyEnvelopes>, "Recovery key envelopes";
        get "/account" (), Nothing => Of<AccountInfo>, "The account of the session";
        post "/account/accept" (), Of<AcceptAccount> => Of<AccountInfo>, "Accept the invitation of an account";
        post "/account/close" (), Of<CloseAccount> => Of<AccountInfo>, "Ask for the closure of the account";
        post "/account/reopen" (), AnyJson => Of<AccountInfo>, "Take a closure back";
        put "/account/storage" (), Of<SetStorage> => Of<AccountInfo>, "Name a storage of the account";
        delete "/account/storage" (), Nothing => Of<AccountInfo>, "Forget the storage of the account";
        get "/account/records" (), Nothing => AnyJson, "Everything that the service holds about the account";
        get "/account/exports/{vault}" ExportQuery, Nothing => Of<ExportPage>, "The files of the recovery root of a vault";
        get "/account/exports/{vault}/file" FileQuery, Nothing => Raw, "One of these files";
        get "/admin/{section}" (), Nothing => AnyJson, "One section of the console";
        post "/admin/invitations" (), Of<InviteAccount> => Of<AccountInvited>, "Invite an account";
        post "/admin/invitations/{invitation}/withdraw" (), AnyJson => AnyJson, "Withdraw an invitation";
        post "/admin/accounts/{account}/{action}" (), Of<ChangeAccount> => AnyJson, "Change an account: suspend, resume, close, reopen or quota";
        get "/memberships" (), Nothing => Of<Memberships>, "The vaults of the account";
        post "/invitations/accept" (), Of<AcceptInvitation> => Of<Membership>, "Accept an invitation into a shared vault";
        post "/vaults/{vault}/leave" (), AnyJson => Of<MemberRemoved>, "Leave a shared vault";
        get "/vaults/{vault}/members" (), Nothing => Of<Members>, "The people of a shared vault";
        post "/vaults/{vault}/members" (), Of<InviteMember> => Of<Invited>, "Invite a person into a shared vault";
        post "/vaults/{vault}/members/{member}/remove" (), AnyJson => Of<MemberRemoved>, "End a membership";
        post "/vaults/{vault}/jobs" (), Of<CreateJob> => Of<JobInfo>, "Ask for a derivative";
        get "/vaults/{vault}/jobs/offers" OffersQuery, Nothing => Of<Jobs>, "Jobs that wait for a device";
        post "/jobs/{job}/lease" (), AnyJson => Of<Lease>, "Take a job";
        post "/jobs/{job}/lease/renew" (), Of<LeaseRef> => Of<Lease>, "Keep a job";
        post "/jobs/{job}/result" (), Of<SubmitResult> => Of<JobInfo>, "Hand in the result of a job";
        post "/jobs/{job}/fail" (), Of<FailJob> => Of<JobInfo>, "Give a job back";
        post "/jobs/{job}/release" (), Of<LeaseRef> => Of<JobInfo>, "Let another device do a job";
        get "/vaults/{vault}/workers" (), Nothing => Of<Workers>, "The orders to headless workers and their reports";
        put "/vaults/{vault}/workers/{device}/{kind}" (), Of<SignedNote> => Nothing, "Store the order to a worker or the report of one: the kind is order or report";
        get "/vaults/{vault}/conversions" (), Nothing => Of<ConverterInfo>, "The converter of the server, where there is one";
        post "/vaults/{vault}/conversions" (), Of<StartConversion> => Of<Conversion>, "Let the server convert one video";
        get "/vaults/{vault}/conversions/{conversion}/runs/{run}/pieces/{piece}" PieceQuery, Nothing => Raw, "The next piece of a conversion";
        delete "/vaults/{vault}/conversions/{conversion}" (), Nothing => Nothing, "End a conversion";
        get "/vaults/{vault}/fetcher" (), Nothing => Of<FetcherInfo>, "The fetcher of the server, where there is one";
        post "/vaults/{vault}/fetcher/looks" (), Of<LookAtLink> => Of<LinkFound>, "What is at a link";
        get "/vaults/{vault}/fetches" (), Nothing => Of<Fetches>, "The downloads from the web";
        post "/vaults/{vault}/fetches" (), Of<StartFetch> => Of<FetchInfo>, "Let the server download a link";
        delete "/vaults/{vault}/fetches/{fetch}" EndFetch, Nothing => Nothing, "End a download from the web";
        post "/vaults/{vault}/fetches/{fetch}/take" (), Of<TakeFetch> => Of<TakenFetch>, "Finish a download from the web";
        get "/vaults/{vault}/fetches/{fetch}/files/{file}" (), Nothing => Raw, "The encrypted facts of one of its files";
        get "/vaults/{vault}/fragments" FragmentQuery, Nothing => Of<Fragments>, "The fragments of the content index";
        get "/vaults/{vault}/sidecars" SidecarQuery, Nothing => Of<Sidecars>, "The derivatives of a version";
        post "/vaults/{vault}/sidecars" (), Of<PublishSidecars> => Of<Sidecars>, "Store derivatives";
        get "/vaults/{vault}/sidecars/{digest}" (), Nothing => Raw, "One derivative";
        post "/vaults/{vault}/derivative-drops" (), Of<DropDerivatives> => Of<DerivativesDropped>, "Delete derivatives";
        get "/vaults/{vault}/deletion-plans" (), Nothing => Of<Plans>, "Deletion plans";
        post "/vaults/{vault}/deletion-plans" (), Of<SubmitPlan> => Of<PlanInfo>, "Submit a deletion plan";
        post "/vaults/{vault}/deletion-plans/{plan}/cancel" (), AnyJson => Of<PlanInfo>, "Cancel a deletion plan";
    }
    let header = |name: &str| json!({ "type": "apiKey", "in": "header", "name": name });
    json!({
        "openapi": "3.1.0",
        "info": {
            "title": "Drive protocol",
            "version": PROTOCOL_VERSIONS.last().unwrap().to_string(),
            "description": "Ciphertext bodies are raw bytes, record bytes inside JSON are \
                base64, identifiers and digests are lowercase hex. A field that is not required \
                can be missing, as in an answer of an earlier service. A client ignores fields \
                that it does not know. A request that acts for a device is signed over its \
                method, path with query, body digest, device, time and nonce.",
        },
        "security": [{ "session": [], "device": [], "time": [], "nonce": [], "signature": [] }],
        "paths": d.paths,
        "components": {
            "schemas": d.generator.take_definitions(true),
            "securitySchemes": {
                "session": { "type": "http", "scheme": "bearer" },
                "device": header(headers::DEVICE),
                "time": header(headers::TIME),
                "nonce": header(headers::NONCE),
                "signature": header(headers::SIGNATURE),
            },
        },
    })
}

#[test]
fn the_published_schema_is_that_of_the_types() {
    let text = serde_json::to_string_pretty(&current()).unwrap() + "\n";
    let version = PROTOCOL_VERSIONS.last().unwrap();
    let file = format!("{}/schema/v{version}.json", env!("CARGO_MANIFEST_DIR"));
    if std::env::var_os("DRIVE_WRITE_SCHEMA").is_some() {
        std::fs::write(&file, &text).unwrap();
    }
    assert!(
        std::fs::read_to_string(&file).unwrap_or_default() == text,
        "the wire types changed: look at the change of {file} after a run with DRIVE_WRITE_SCHEMA=1"
    );
}

#[test]
fn every_version_has_its_schema() {
    let served: Vec<u32> = SCHEMAS.iter().map(|s| s.0).collect();
    assert_eq!(served, PROTOCOL_VERSIONS);
    for (v, text) in SCHEMAS {
        let d: Value = serde_json::from_str(text).unwrap();
        assert_eq!(d["info"]["version"], v.to_string());
    }
}
