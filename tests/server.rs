//! The web server and its sign-in, against a stand-in for Cloudflare's keys.

#![cfg(feature = "server")]

mod common;

use axum::Router;
use axum::routing::get;
use common::{Fixture, reopen};
use jsonwebtoken::jwk::{Jwk, KeyAlgorithm};
use jsonwebtoken::{Algorithm, EncodingKey, Header, encode};
use memory_graph::access::{Access, Refusal};
use memory_graph::mcp::Server;
use memory_graph::server;
use rsa::pkcs1::EncodeRsaPrivateKey;
use serde_json::{Value, json};
use std::net::SocketAddr;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};
use tokio::net::TcpListener;

const TEAM: &str = "https://team.example";
const AUDIENCE: &str = "this-application";
const OWNER: &str = "owner@example.com";

/// Made afresh for each run, so no key is kept in the repository.
static KEYS: LazyLock<[EncodingKey; 2]> = LazyLock::new(|| {
    [(), ()].map(|()| {
        let key = rsa::PrivateKey::new(&mut rand::rng(), 2048).unwrap();
        EncodingKey::from_rsa_der(key.to_pkcs1_der().unwrap().as_bytes())
    })
});

fn public(key: &EncodingKey, id: &str) -> Jwk {
    let mut jwk = Jwk::from_encoding_key(key, Algorithm::RS256).unwrap();
    jwk.common.key_id = Some(id.into());
    jwk.common.key_algorithm = Some(KeyAlgorithm::RS256);
    jwk
}

fn claims() -> Value {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();
    json!({"iss": TEAM, "aud": [AUDIENCE], "email": OWNER, "sub": "1",
        "iat": now, "nbf": now, "exp": now + 900})
}

fn sign(key: &EncodingKey, id: &str, claims: &Value) -> String {
    let header = Header {
        kid: Some(id.into()),
        ..Header::new(Algorithm::RS256)
    };
    encode(&header, claims, key).unwrap()
}

fn good_token() -> String {
    sign(&KEYS[0], "one", &claims())
}

async fn listen(router: Router) -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, router).await });
    address
}

/// What Cloudflare publishes, which a test can change while it runs.
type Published = Arc<Mutex<Vec<Jwk>>>;

async fn cloudflare() -> (Published, String) {
    let keys: Published = Arc::new(Mutex::new(vec![public(&KEYS[0], "one")]));
    let shared = keys.clone();
    let answer = move || {
        let keys = shared.lock().unwrap().clone();
        async move { json!({"keys": keys, "public_cert": {}}).to_string() }
    };
    let address = listen(Router::new().route("/certs", get(answer))).await;
    (keys, format!("http://{address}/certs"))
}

struct Site {
    fixture: Fixture,
    address: SocketAddr,
}

impl Site {
    async fn new() -> Self {
        let fixture = Fixture::new();
        let (_, keys_url) = cloudflare().await;
        let access = Access::new(TEAM, &keys_url, AUDIENCE, OWNER).unwrap();
        let mcp = Server::new(reopen(fixture.folder.path(), &fixture.clock));
        let address = listen(server::router(mcp, access)).await;
        Self { fixture, address }
    }

    /// The status and body for a message sent with these headers.
    async fn send(&self, headers: &[(&str, &str)], body: String) -> (u16, Value) {
        let url = format!("http://{}/mcp", self.address);
        let headers: Vec<_> = headers
            .iter()
            .map(|(n, v)| (n.to_string(), v.to_string()))
            .collect();
        let call = move || {
            let web: ureq::Agent = ureq::Agent::config_builder()
                .http_status_as_error(false)
                .build()
                .into();
            let mut request = web.post(url).header("content-type", "application/json");
            for (name, value) in headers {
                request = request.header(name, value);
            }
            let mut response = request.send(body).unwrap();
            let text = response.body_mut().read_to_string().unwrap();
            (
                response.status().as_u16(),
                serde_json::from_str(&text).unwrap_or(Value::Null),
            )
        };
        tokio::task::spawn_blocking(call).await.unwrap()
    }

    async fn modern(&self, method: &str, mut params: Value) -> (u16, Value) {
        let token = good_token();
        let mut headers = vec![
            ("cf-access-jwt-assertion", token.as_str()),
            ("mcp-protocol-version", "2026-07-28"),
            ("mcp-method", method),
        ];
        let name = params["name"].as_str().map(str::to_owned);
        headers.extend(name.as_deref().map(|name| ("mcp-name", name)));
        params["_meta"] = json!({
            "io.modelcontextprotocol/protocolVersion": "2026-07-28",
            "io.modelcontextprotocol/clientCapabilities": {},
        });
        let body = json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params});
        self.send(&headers, body.to_string()).await
    }
}

fn save(summary: &str) -> Value {
    json!({"name": "save", "arguments": {"summary": summary, "body": "b", "source": "a test"}})
}

#[tokio::test(flavor = "multi_thread")]
async fn only_the_owner_gets_in() {
    let mut site = Site::new().await;
    let with = |change: &dyn Fn(&mut Value)| {
        let mut claims = claims();
        change(&mut claims);
        sign(&KEYS[0], "one", &claims)
    };
    let now = claims()["iat"].as_u64().unwrap();
    let parts: Vec<String> = good_token().split('.').map(str::to_owned).collect();
    let unsigned = "eyJhbGciOiJub25lIiwidHlwIjoiSldUIiwia2lkIjoib25lIn0"; // {"alg":"none","kid":"one"}
    let shared_secret = Header {
        kid: Some("one".into()),
        ..Header::new(Algorithm::HS256)
    };
    let public_key = serde_json::to_vec(&public(&KEYS[0], "one")).unwrap();
    let swapped = encode(
        &shared_secret,
        &claims(),
        &EncodingKey::from_secret(&public_key).unwrap(),
    )
    .unwrap();
    let other_claims = with(&|c| c["sub"] = json!("2"));

    let cases = [
        ("missing", None, 401),
        ("empty", Some(String::new()), 401),
        ("not a token", Some("let me in".into()), 401),
        ("expired", Some(with(&|c| c["exp"] = json!(now - 60))), 401),
        (
            "never expires",
            Some(with(&|c| drop(c.as_object_mut().unwrap().remove("exp")))),
            401,
        ),
        (
            "not valid yet",
            Some(with(&|c| c["nbf"] = json!(now + 600))),
            401,
        ),
        (
            "for another application",
            Some(with(&|c| c["aud"] = json!(["another"]))),
            401,
        ),
        (
            "for no application",
            Some(with(&|c| drop(c.as_object_mut().unwrap().remove("aud")))),
            401,
        ),
        (
            "from another team",
            Some(with(&|c| c["iss"] = json!("https://other.example"))),
            401,
        ),
        (
            "signed by a stranger",
            Some(sign(&KEYS[1], "one", &claims())),
            401,
        ),
        (
            "signed with an unknown key",
            Some(sign(&KEYS[1], "two", &claims())),
            401,
        ),
        ("not signed", Some(format!("{unsigned}.{}.", parts[1])), 401),
        ("signed with the public key", Some(swapped), 401),
        (
            "changed after signing",
            Some(format!(
                "{}.{}.{}",
                parts[0],
                other_claims.split('.').nth(1).unwrap(),
                parts[2]
            )),
            401,
        ),
        (
            "somebody else",
            Some(with(&|c| c["email"] = json!("other@example.com"))),
            403,
        ),
        (
            "a longer address",
            Some(with(&|c| c["email"] = json!("owner@example.com.example"))),
            403,
        ),
        (
            "a program",
            Some(with(&|c| drop(c.as_object_mut().unwrap().remove("email")))),
            403,
        ),
        ("the owner", Some(good_token()), 200),
        (
            "the owner, in capitals",
            Some(with(&|c| c["email"] = json!("Owner@Example.com"))),
            200,
        ),
    ];
    for (n, (who, token, expected)) in cases.into_iter().enumerate() {
        let mut headers = vec![("mcp-protocol-version", "2025-06-18")];
        headers.extend(token.as_deref().map(|t| ("cf-access-jwt-assertion", t)));
        let body = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": save(&format!("Fact {n}"))});
        let (status, answer) = site.send(&headers, body.to_string()).await;
        assert_eq!(status, expected, "{who}");
        assert_eq!(answer.is_null(), expected != 200, "{who} was told {answer}");
    }
    // Only the owner's two saves were done.
    assert_eq!(site.fixture.store.stats().unwrap().total(), 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn keys_are_replaced_and_must_be_had() {
    let check = |access: Arc<Access>, token: String| async move {
        tokio::task::spawn_blocking(move || access.check(Some(&token)))
            .await
            .unwrap()
    };
    // Both keys are out while Cloudflare moves from one to the other.
    let (keys, url) = cloudflare().await;
    keys.lock().unwrap().push(public(&KEYS[1], "two"));
    let access = Arc::new(Access::new(TEAM, &url, AUDIENCE, OWNER).unwrap());
    assert_eq!(check(access.clone(), good_token()).await, Ok(()));
    assert_eq!(
        check(access, sign(&KEYS[1], "two", &claims())).await,
        Ok(())
    );

    // With no keys to check against, nobody gets in.
    let access = Arc::new(Access::new(TEAM, "http://127.0.0.1:1/certs", AUDIENCE, OWNER).unwrap());
    let refused = check(access, good_token()).await;
    assert!(
        matches!(refused, Err(Refusal::CannotCheck(_))),
        "{refused:?}"
    );
}

#[test]
fn it_will_not_start_without_knowing_the_owner() {
    assert!(Access::cloudflare("team", "audience", " ").is_err());
    assert!(Access::cloudflare("team", "", "owner@example.com").is_err());
    assert!(Access::cloudflare("evil.example/", "audience", "owner@example.com").is_err());
}

#[tokio::test(flavor = "multi_thread")]
async fn clients_of_both_kinds_share_the_memories() {
    let site = Site::new().await;
    let token = good_token();
    let older = |body: Value| {
        let headers = [
            ("cf-access-jwt-assertion", token.clone()),
            ("mcp-protocol-version", "2025-11-25".into()),
        ];
        let site = &site;
        async move {
            let headers: Vec<_> = headers.iter().map(|(n, v)| (*n, v.as_str())).collect();
            site.send(&headers, body.to_string()).await
        }
    };
    let hello = json!({"jsonrpc": "2.0", "id": 1, "method": "initialize",
        "params": {"protocolVersion": "2025-11-25", "capabilities": {}, "clientInfo": {"name": "t", "version": "1"}}});
    let (status, answer) = older(hello).await;
    assert_eq!(
        (status, &answer["result"]["protocolVersion"]),
        (200, &json!("2025-11-25"))
    );
    assert_eq!(
        older(json!({"jsonrpc": "2.0", "method": "notifications/initialized"}))
            .await
            .0,
        202
    );

    assert_eq!(
        site.modern("tools/call", save("The kiln is hot")).await.0,
        200
    );
    let scan = json!({"name": "scan", "arguments": {"query": "kiln"}});
    let (_, answer) =
        older(json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": scan})).await;
    assert!(
        answer["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("The kiln is hot")
    );
    let mut signed = save("The clay is wet");
    signed["arguments"]["by"] = json!("Duet, pottery channel");
    assert_eq!(site.modern("tools/call", signed).await.0, 200);
    let who = json!({"name": "who", "arguments": {}});
    let (_, answer) = site.modern("tools/call", who).await;
    let text = answer["result"]["content"][0]["text"].as_str().unwrap();
    assert!(
        text.contains("- Duet, pottery channel: 1 saved") && text.contains("- no label: 1 saved"),
        "{text}"
    );
    // An older client in between doesn't confuse a newer one.
    let (status, answer) = site.modern("tools/list", json!({})).await;
    assert_eq!(
        (status, &answer["result"]["resultType"]),
        (200, &json!("complete"))
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn bad_requests_get_the_right_status() {
    let site = Site::new().await;
    let token = good_token();
    let signed_in = ("cf-access-jwt-assertion", token.as_str());
    let body = |version: &str| {
        json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": {"_meta": {
            "io.modelcontextprotocol/protocolVersion": version,
            "io.modelcontextprotocol/clientCapabilities": {}}}})
        .to_string()
    };
    let version = ("mcp-protocol-version", "2026-07-28");
    let method = ("mcp-method", "tools/list");
    for (why, headers, body, status, code) in [
        ("not JSON", vec![signed_in], "{".to_owned(), 400, -32700),
        (
            "no headers",
            vec![signed_in],
            body("2026-07-28"),
            400,
            -32020,
        ),
        (
            "no method header",
            vec![signed_in, version],
            body("2026-07-28"),
            400,
            -32020,
        ),
        (
            "another method",
            vec![signed_in, version, ("mcp-method", "ping")],
            body("2026-07-28"),
            400,
            -32020,
        ),
        (
            "another version",
            vec![signed_in, version, method],
            body("2030-01-01"),
            400,
            -32020,
        ),
        (
            "a future version",
            vec![signed_in, ("mcp-protocol-version", "2030-01-01"), method],
            body("2030-01-01"),
            400,
            -32022,
        ),
    ] {
        let (got, answer) = site.send(&headers, body).await;
        assert_eq!(
            (got, answer["error"]["code"].as_i64()),
            (status, Some(code)),
            "{why}"
        );
    }
    assert_eq!(site.modern("resources/list", json!({})).await.0, 404);

    // Another site's page can't use the owner's browser to get here.
    let headers = [signed_in, ("origin", "https://evil.example")];
    assert_eq!(site.send(&headers, "{}".into()).await.0, 403);
    let headers = [signed_in, version, method, ("origin", "https://claude.ai")];
    assert_eq!(site.send(&headers, body("2026-07-28")).await.0, 200);
    let huge = "x".repeat(300 * 1024);
    assert_eq!(site.send(&[signed_in], huge).await.0, 413);
}
