//! Headless remote-v2 test controller.
//!
//! This is an explicit test harness hidden behind `--remote-test-controller`;
//! it is not a production CLI surface. It lets local QA exercise the pinned
//! TLS pairing path without the closed-source iPhone companion.

use serde_json::{Value, json};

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

fn seed_test_account() -> Result<Value, String> {
    let account = json!({
        "accountUrl": "https://account.test.local",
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
    Ok(json!({"ok": true, "accountUrl": account["accountUrl"], "userId": account["userId"]}))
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

async fn pair(args: &[String]) -> Result<Value, String> {
    let bundle_path = required(args, "--bundle")?;
    let endpoint_url = required(args, "--endpoint")?;
    let label =
        arg_value(args, "--label").unwrap_or_else(|| "headless-test-controller".to_string());
    let bundle_text = std::fs::read_to_string(&bundle_path)
        .map_err(|error| format!("failed to read pairing bundle: {error}"))?;
    let bundle: Value = serde_json::from_str(&bundle_text)
        .map_err(|error| format!("pairing bundle is invalid JSON: {error}"))?;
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
        vec![crate::remote_client::RemoteEndpoint {
            transport: "loopback".to_string(),
            url: endpoint_url,
        }],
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

pub async fn run(args: &[String]) -> Result<Value, String> {
    match args.first().map(String::as_str) {
        Some("seed-test-account") => seed_test_account(),
        Some("setup-invitation") => setup_invitation(
            arg_value(args, "--label").unwrap_or_else(|| "headless-test-host".to_string()),
        ),
        Some("pair") => pair(args).await,
        _ => Err(
            "usage: --remote-test-controller seed-test-account|setup-invitation|pair".to_string(),
        ),
    }
}
