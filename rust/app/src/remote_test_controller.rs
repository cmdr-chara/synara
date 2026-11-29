//! Headless remote-v2 test controller.
//!
//! This is an explicit test harness hidden behind `--remote-test-controller`;
//! it is not a production CLI surface. It lets local QA exercise the pinned
//! TLS pairing and post-pairing session/RPC path without the closed-source
//! iPhone companion.

use base64::Engine as _;
use ed25519_dalek::Signer as _;
use futures_util::{SinkExt as _, StreamExt as _};
use serde_json::{Value, json};
use std::io::{Read as _, Write as _};

fn arg_value(args: &[String], name: &str) -> Option<String> {
    args.windows(2)
        .find(|pair| pair[0] == name)
        .map(|pair| pair[1].clone())
}

fn required(args: &[String], name: &str) -> Result<String, String> {
    arg_value(args, name).ok_or_else(|| format!("missing {name}"))
}

fn secrets_dir() -> String {
    format!("{}/secrets", crate::todo::state_dir())
}

fn environment_id() -> Result<String, String> {
    crate::server_env::environment_id(&crate::todo::state_dir())
        .ok_or_else(|| "host environment id is missing; start the host once first".to_string())
}

fn scope() -> Result<crate::remote_pairing::TrustScope, String> {
    let environment_id = environment_id()?;
    crate::remote_pairing::local_scope(&secrets_dir(), &environment_id)
        .ok_or_else(|| "host remote trust scope is unavailable".to_string())
}

fn b64u(bytes: &[u8]) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

fn b64u_decode(text: &str) -> Result<Vec<u8>, String> {
    base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(text)
        .map_err(|_| "invalid test account key encoding".to_string())
}

fn test_account_fixture_path() -> std::path::PathBuf {
    std::path::Path::new(&secrets_dir()).join("test-account-service.json")
}

fn write_private_json(path: &std::path::Path, value: &Value) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    }
    let tmp = path.with_extension("json.tmp");
    std::fs::write(
        &tmp,
        format!(
            "{}\n",
            serde_json::to_string_pretty(value).map_err(|e| e.to_string())?
        ),
    )
    .map_err(|error| error.to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600));
    }
    std::fs::rename(&tmp, path).map_err(|error| error.to_string())
}

fn seed_test_account() -> Result<Value, String> {
    let listener = std::net::TcpListener::bind("127.0.0.1:0")
        .map_err(|error| format!("failed to reserve test account port: {error}"))?;
    let port = listener
        .local_addr()
        .map_err(|error| error.to_string())?
        .port();
    drop(listener);

    let signing = ed25519_dalek::SigningKey::generate(&mut rand_core::OsRng);
    let verifying = signing.verifying_key();
    let account_url = format!("http://127.0.0.1:{port}");
    let fixture = json!({
        "accountUrl": account_url,
        "kid": "test-account-key",
        "privateKey": b64u(&signing.to_bytes()),
        "publicKey": b64u(&verifying.to_bytes()),
    });
    write_private_json(&test_account_fixture_path(), &fixture)?;

    let account = json!({
        "accountUrl": account_url,
        "workosClientId": "test-client",
        "workosApiUrl": "https://workos.test.local",
        "accessToken": "test-access-token",
        "refreshToken": "test-refresh-token",
        "organizationId": "org-test",
        "userId": "user-test",
        "hostId": "host-test",
        "hostKeyGeneration": 1,
    });
    crate::account::write_account_file(&account).map_err(|error| error.0)?;
    Ok(json!({"ok": true, "accountUrl": account_url, "userId": account["userId"]}))
}

fn read_test_account_fixture() -> Result<Value, String> {
    let text = std::fs::read_to_string(test_account_fixture_path())
        .map_err(|_| "test account fixture missing; run seed-test-account first".to_string())?;
    let fixture: Value =
        serde_json::from_str(&text).map_err(|_| "test account fixture is invalid".to_string())?;
    if fixture
        .get("accountUrl")
        .and_then(Value::as_str)
        .is_none_or(str::is_empty)
    {
        return Err("test account fixture is invalid".to_string());
    }
    Ok(fixture)
}

fn fixture_port(account_url: &str) -> Result<u16, String> {
    let rest = account_url
        .strip_prefix("http://127.0.0.1:")
        .ok_or_else(|| "test account URL must use loopback http".to_string())?;
    rest.split('/')
        .next()
        .unwrap_or_default()
        .parse::<u16>()
        .map_err(|_| "test account URL has no valid port".to_string())
}

fn serve_test_account_keys(fixture: &Value) -> Result<(), String> {
    let account_url = fixture
        .get("accountUrl")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let port = fixture_port(account_url)?;
    let listener = std::net::TcpListener::bind(("127.0.0.1", port))
        .map_err(|error| format!("failed to start test account service on port {port}: {error}"))?;
    let jwks = json!({
        "keys": [{
            "kty": "OKP",
            "crv": "Ed25519",
            "alg": "EdDSA",
            "use": "sig",
            "kid": fixture.get("kid").and_then(Value::as_str).unwrap_or("test-account-key"),
            "x": fixture.get("publicKey").and_then(Value::as_str).unwrap_or_default(),
        }]
    })
    .to_string();
    std::thread::spawn(move || {
        while let Ok((mut stream, _)) = listener.accept() {
            let mut buffer = [0u8; 8192];
            let _ = stream.read(&mut buffer);
            let body = jwks.clone();
            let response = format!(
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = stream.write_all(response.as_bytes());
        }
    });
    Ok(())
}

fn signed_test_grant(
    fixture: &Value,
    device_jkt: &str,
    host_id: &str,
    environment_id: &str,
    user_id: &str,
) -> Result<String, String> {
    let private = b64u_decode(
        fixture
            .get("privateKey")
            .and_then(Value::as_str)
            .unwrap_or_default(),
    )?;
    let private: [u8; 32] = private
        .try_into()
        .map_err(|_| "test account private key has invalid length".to_string())?;
    let signing = ed25519_dalek::SigningKey::from_bytes(&private);
    let account_url = fixture
        .get("accountUrl")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0);
    let header = b64u(
        json!({
            "alg": "EdDSA",
            "typ": crate::host_grant_verify::_grant_wire_type_for_test(),
            "kid": fixture.get("kid").and_then(Value::as_str).unwrap_or("test-account-key"),
        })
        .to_string()
        .as_bytes(),
    );
    let payload = b64u(
        json!({
            "iss": crate::account::account_api_issuer(account_url),
            "sub": user_id,
            "aud": "synara-relay",
            "iat": now,
            "exp": now + 30,
            "jti": crate::orchestration_engine::uuid_v4(),
            "hostId": host_id,
            "environmentId": environment_id,
            "cnf": {"jkt": device_jkt},
            "scope": [crate::host_auth_verify::HOST_CONNECT_SCOPE],
        })
        .to_string()
        .as_bytes(),
    );
    let input = format!("{header}.{payload}");
    let signature = signing.sign(input.as_bytes());
    Ok(format!("{input}.{}", b64u(&signature.to_bytes())))
}

fn setup_invitation(label: String) -> Result<Value, String> {
    let environment_id = environment_id()?;
    let tls_path = crate::remote_tls::remote_tls_identity_path(&secrets_dir());
    let tls_identity =
        crate::remote_tls::initialize_remote_tls_identity(&tls_path, &environment_id)?;
    let scope = scope()?;
    let conn = crate::remote_pairing::open()?;
    let invite = crate::remote_pairing::create_invite(&conn, &scope)?;
    crate::remote_pairing::set_allow_connections(&conn, &scope, true)?;
    Ok(json!({
        "v": 2,
        "environmentId": scope.environment_id,
        "rootFingerprint": scope.root_fingerprint,
        "accountAuthority": scope.account_authority,
        "userId": scope.user_id,
        "organizationId": scope.organization_id,
        "channel": "dev",
        "rootCertificate": tls_identity.root_certificate,
        "hostId": "host-test",
        "label": label,
        "inviteId": invite.invite_id,
        "secret": invite.secret,
        "expiresAt": invite.expires_at,
    }))
}

fn self_approve(invite_id: String, device_jkt: String) {
    tokio::spawn(async move {
        for _ in 0..40 {
            tokio::time::sleep(std::time::Duration::from_millis(250)).await;
            let invite_id = invite_id.clone();
            let device_jkt = device_jkt.clone();
            let approved = tokio::task::spawn_blocking(move || {
                let scope = scope()?;
                let conn = crate::remote_pairing::open()?;
                crate::remote_pairing::approve(&conn, &scope, &invite_id, &device_jkt, "approval")
            })
            .await
            .unwrap_or_else(|_| Err("approval worker failed".to_string()))
            .unwrap_or(false);
            if approved {
                return;
            }
        }
    });
}

fn read_bundle(args: &[String]) -> Result<Value, String> {
    let bundle_path = required(args, "--bundle")?;
    let bundle_text = std::fs::read_to_string(&bundle_path)
        .map_err(|error| format!("failed to read pairing bundle: {error}"))?;
    serde_json::from_str(&bundle_text)
        .map_err(|error| format!("pairing bundle is invalid JSON: {error}"))
}

fn endpoints(args: &[String]) -> Result<Vec<crate::remote_client::RemoteEndpoint>, String> {
    Ok(vec![crate::remote_client::RemoteEndpoint {
        transport: "loopback".to_string(),
        url: required(args, "--endpoint")?,
    }])
}

async fn pair(args: &[String]) -> Result<Value, String> {
    let bundle = read_bundle(args)?;
    let label =
        arg_value(args, "--label").unwrap_or_else(|| "headless-test-controller".to_string());
    let identity_path = crate::device_identity::device_identity_path(&secrets_dir());
    let identity = crate::device_identity::load_or_create(&identity_path)?;
    let self_approve_enabled = args.iter().any(|arg| arg == "--self-approve");
    if self_approve_enabled {
        let invite_id = bundle
            .get("inviteId")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        if invite_id.is_empty() {
            return Err("pairing bundle has no inviteId".to_string());
        }
        self_approve(invite_id, identity.jkt.clone());
    }
    let outcome = crate::remote_client::pair_remote_host(
        endpoints(args)?,
        &bundle,
        &identity,
        &label,
        || Err("owner grant unavailable in headless pairing test".to_string()),
    )
    .await?;
    Ok(json!({
        "ok": true,
        "transport": outcome.transport,
        "deviceJkt": identity.jkt,
        "environmentId": bundle.get("environmentId").cloned().unwrap_or(Value::Null),
    }))
}

async fn rpc_call(
    session: &mut crate::remote_client::DialedSession,
    tag: &str,
    payload: Value,
) -> Result<Value, String> {
    let request_id = crate::orchestration_engine::uuid_v4();
    let request = json!({
        "_tag": "Request",
        "id": request_id,
        "tag": tag,
        "payload": payload,
        "headers": [],
    });
    session
        .socket
        .send(tokio_tungstenite::tungstenite::Message::Text(
            request.to_string().into(),
        ))
        .await
        .map_err(|error| format!("remote RPC send failed: {error}"))?;
    while let Some(frame) =
        tokio::time::timeout(std::time::Duration::from_secs(10), session.socket.next())
            .await
            .map_err(|_| "remote RPC timed out".to_string())?
    {
        let frame = frame.map_err(|error| format!("remote RPC read failed: {error}"))?;
        let tokio_tungstenite::tungstenite::Message::Text(text) = frame else {
            continue;
        };
        let parsed: Value = serde_json::from_str(&text)
            .map_err(|_| "remote RPC returned invalid JSON".to_string())?;
        if parsed.get("requestId").and_then(Value::as_str) != Some(request_id.as_str()) {
            continue;
        }
        if parsed.get("_tag").and_then(Value::as_str) == Some("Exit") {
            return Ok(parsed);
        }
    }
    Err("remote RPC closed before replying".to_string())
}

async fn dial(args: &[String]) -> Result<Value, String> {
    let bundle = read_bundle(args)?;
    let fixture = read_test_account_fixture()?;
    serve_test_account_keys(&fixture)?;
    let identity_path = crate::device_identity::device_identity_path(&secrets_dir());
    let identity = crate::device_identity::load_or_create(&identity_path)?;
    let account = crate::account::read_session_file()
        .ok_or_else(|| "test account session missing; run seed-test-account first".to_string())?;
    let user_id = account
        .get("userId")
        .and_then(Value::as_str)
        .unwrap_or("user-test")
        .to_string();
    let host_id = account
        .get("hostId")
        .and_then(Value::as_str)
        .unwrap_or("host-test")
        .to_string();
    let environment_id = bundle
        .get("environmentId")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    if environment_id.is_empty() {
        return Err("pairing bundle has no environmentId".to_string());
    }
    let grant_fixture = fixture.clone();
    let grant_device_jkt = identity.jkt.clone();
    let grant_host_id = host_id.clone();
    let grant_environment_id = environment_id.clone();
    let grant_user_id = user_id.clone();
    let mut session = crate::remote_client::dial_remote_host(
        crate::remote_client::DialSessionInput {
            endpoints: endpoints(args)?,
            anchor_environment_id: environment_id,
            root_certificate: bundle
                .get("rootCertificate")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
            client: Value::Null,
        },
        &identity,
        &user_id,
        move || {
            signed_test_grant(
                &grant_fixture,
                &grant_device_jkt,
                &grant_host_id,
                &grant_environment_id,
                &grant_user_id,
            )
        },
    )
    .await?;
    let rpc_tag = arg_value(args, "--rpc-tag").unwrap_or_else(|| "server.getEnvironment".into());
    let rpc_payload = match arg_value(args, "--rpc-payload") {
        Some(raw) => serde_json::from_str(&raw)
            .map_err(|error| format!("--rpc-payload is invalid JSON: {error}"))?,
        None => json!({}),
    };
    let rpc = rpc_call(&mut session, &rpc_tag, rpc_payload).await?;
    Ok(json!({
        "ok": true,
        "transport": session.transport,
        "deviceJkt": identity.jkt,
        "credentialExpiresAtSeconds": session.credential_expires_at_seconds,
        "compatibility": session.compatibility,
        "rpc": rpc,
    }))
}

fn revoke_device(args: &[String]) -> Result<Value, String> {
    let device_jkt = match arg_value(args, "--device-jkt") {
        Some(value) => value,
        None => {
            let identity_path = crate::device_identity::device_identity_path(&secrets_dir());
            crate::device_identity::load_or_create(&identity_path)?.jkt
        }
    };
    let conn = crate::remote_pairing::open()?;
    let scope = scope()?;
    crate::remote_pairing::revoke_device(&conn, &scope, &device_jkt)?;
    Ok(json!({"ok": true, "deviceJkt": device_jkt, "revoked": true}))
}

pub async fn run(args: &[String]) -> Result<Value, String> {
    match args.first().map(String::as_str) {
        Some("seed-test-account") => seed_test_account(),
        Some("setup-invitation") => setup_invitation(
            arg_value(args, "--label").unwrap_or_else(|| "headless-test-host".to_string()),
        ),
        Some("pair") => pair(args).await,
        Some("dial") => dial(args).await,
        Some("revoke-device") => revoke_device(args),
        _ => Err(
            "usage: --remote-test-controller seed-test-account|setup-invitation|pair|dial|revoke-device"
                .to_string(),
        ),
    }
}
