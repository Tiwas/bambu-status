use crate::config::{CameraMode, CloudRegion, ConnectionMode, PrinterConfig, PrinterModel};
use base64::Engine;
use reqwest::Client;
use serde_json::{json, Value};
use std::time::Duration;

#[derive(Clone, Debug)]
pub enum LoginResult {
    Authenticated {
        access_token: String,
        uid: String,
    },
    NeedsEmailCode,
    NeedsTfa {
        tfa_key: String,
    },
}

#[derive(Clone, Debug)]
pub struct CloudDevice {
    pub serial: String,
    pub name: String,
    pub model: PrinterModel,
    pub access_code: String,
}

fn build_client() -> Result<Client, String> {
    Client::builder()
        .timeout(Duration::from_secs(20))
        .user_agent("bambu_network_agent/01.09.05.01")
        .build()
        .map_err(|e| format!("HTTP client error: {e}"))
}

pub async fn login(
    region: &CloudRegion,
    email: &str,
    password: &str,
) -> Result<LoginResult, String> {
    let client = build_client()?;
    let url = format!("{}/v1/user-service/user/login", region.api_base());
    let resp = client
        .post(&url)
        .json(&json!({
            "account": email,
            "password": password,
            "apiError": ""
        }))
        .send()
        .await
        .map_err(|e| format!("Login request failed: {e}"))?;

    let status = resp.status();
    let body: Value = resp
        .json()
        .await
        .map_err(|e| format!("Invalid login response ({status}): {e}"))?;

    if let Some(token) = extract_token(&body) {
        let uid = fetch_uid(&client, region, &token).await?;
        return Ok(LoginResult::Authenticated {
            access_token: token,
            uid,
        });
    }

    let login_type = body
        .get("loginType")
        .and_then(|v| v.as_str())
        .unwrap_or("");

    if login_type.eq_ignore_ascii_case("verifyCode") {
        // Trigger email verification code automatically
        let _ = send_email_code(&client, region, email).await;
        return Ok(LoginResult::NeedsEmailCode);
    }

    if login_type.eq_ignore_ascii_case("tfa") {
        let tfa_key = body
            .get("tfaKey")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        return Ok(LoginResult::NeedsTfa { tfa_key });
    }

    let msg = body
        .get("message")
        .or_else(|| body.get("error"))
        .and_then(|v| v.as_str())
        .unwrap_or("Authentication failed");
    Err(format!("Cloud login error ({status}): {msg}"))
}

async fn send_email_code(
    client: &Client,
    region: &CloudRegion,
    email: &str,
) -> Result<(), String> {
    let url = format!("{}/v1/user-service/user/sendemail/code", region.api_base());
    let resp = client
        .post(&url)
        .json(&json!({
            "email": email,
            "type": "codeLogin"
        }))
        .send()
        .await
        .map_err(|e| format!("Failed to request email code: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("Email code request failed ({})", resp.status()));
    }
    Ok(())
}

pub async fn verify_code_login(
    region: &CloudRegion,
    email: &str,
    code: &str,
    tfa_key: Option<&str>,
) -> Result<(String, String), String> {
    let client = build_client()?;

    let resp = if let Some(key) = tfa_key.filter(|k| !k.is_empty()) {
        // Authenticator app 2FA endpoint
        let url = format!("{}/api/sign-in/tfa", region.api_base());
        client
            .post(&url)
            .json(&json!({
                "tfaKey": key,
                "tfaCode": code.trim()
            }))
            .send()
            .await
            .map_err(|e| format!("2FA request failed: {e}"))?
    } else {
        // Email verification code login
        let url = format!("{}/v1/user-service/user/login", region.api_base());
        client
            .post(&url)
            .json(&json!({
                "account": email,
                "code": code.trim()
            }))
            .send()
            .await
            .map_err(|e| format!("Verification login failed: {e}"))?
    };

    let status = resp.status();
    let body: Value = resp
        .json()
        .await
        .map_err(|e| format!("Invalid verification response ({status}): {e}"))?;

    if let Some(token) = extract_token(&body) {
        let uid = fetch_uid(&client, region, &token).await?;
        return Ok((token, uid));
    }

    let msg = body
        .get("message")
        .or_else(|| body.get("error"))
        .and_then(|v| v.as_str())
        .unwrap_or("Verification failed");
    Err(format!("Verification failed ({status}): {msg}"))
}

fn extract_token(body: &Value) -> Option<String> {
    body.get("accessToken")
        .or_else(|| body.get("token"))
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string())
}

async fn fetch_uid(client: &Client, region: &CloudRegion, token: &str) -> Result<String, String> {
    // 1. Try official user preference endpoint
    let url = format!("{}/v1/design-user-service/my/preference", region.api_base());
    if let Ok(resp) = client.get(&url).bearer_auth(token).send().await {
        if let Ok(body) = resp.json::<Value>().await {
            if let Some(uid_val) = body.get("uid") {
                if let Some(u) = uid_val.as_i64() {
                    return Ok(u.to_string());
                }
                if let Some(s) = uid_val.as_str() {
                    if !s.is_empty() {
                        return Ok(s.to_string());
                    }
                }
            }
        }
    }

    // 2. Fallback: decode JWT payload for `username` ("u_12345") or `sub`
    if let Some(uid) = decode_uid_from_jwt(token) {
        return Ok(uid);
    }

    Err("Logged in, but could not determine Bambu user UID".to_string())
}

fn decode_uid_from_jwt(token: &str) -> Option<String> {
    let parts: Vec<&str> = token.split('.').collect();
    if parts.len() < 2 {
        return None;
    }
    let decoded = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(parts[1])
        .ok()?;
    let val: Value = serde_json::from_slice(&decoded).ok()?;
    if let Some(u) = val.get("username").and_then(|v| v.as_str()) {
        return Some(u.trim_start_matches("u_").to_string());
    }
    if let Some(u) = val.get("sub").and_then(|v| v.as_str()) {
        return Some(u.trim_start_matches("u_").to_string());
    }
    None
}

pub async fn fetch_bound_devices(
    region: &CloudRegion,
    token: &str,
) -> Result<Vec<CloudDevice>, String> {
    let client = build_client()?;
    let url = format!("{}/v1/iot-service/api/user/bind", region.api_base());
    let resp = client
        .get(&url)
        .bearer_auth(token)
        .send()
        .await
        .map_err(|e| format!("Failed to fetch devices: {e}"))?;

    let status = resp.status();
    let body: Value = resp
        .json()
        .await
        .map_err(|e| format!("Invalid devices response ({status}): {e}"))?;

    let arr = body
        .get("devices")
        .and_then(|v| v.as_array())
        .ok_or_else(|| format!("No devices array returned ({status})"))?;

    let mut out = Vec::new();
    for d in arr {
        let serial = d
            .get("dev_id")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        if serial.is_empty() {
            continue;
        }
        let name = d
            .get("name")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .unwrap_or(&serial)
            .to_string();
        let model_raw = d
            .get("dev_product_name")
            .or_else(|| d.get("dev_model_name"))
            .and_then(|v| v.as_str())
            .unwrap_or("");
        let access_code = d
            .get("dev_access_code")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        out.push(CloudDevice {
            serial,
            name,
            model: PrinterModel::from_model_str(model_raw),
            access_code,
        });
    }
    Ok(out)
}

pub fn cloud_device_to_config(dev: &CloudDevice) -> PrinterConfig {
    PrinterConfig {
        id: format!("cloud-{}", dev.serial),
        name: dev.name.clone(),
        model: dev.model.clone(),
        connection: ConnectionMode::Cloud,
        ip: String::new(),
        serial: dev.serial.clone(),
        access_code: dev.access_code.clone(),
        camera_mode: CameraMode::Auto,
        camera_url: String::new(),
    }
}

/// Fetches the latest print task cover image URL for a given printer serial from Bambu Cloud.
pub async fn fetch_latest_task_cover_bytes(
    region: &CloudRegion,
    token: &str,
    serial: &str,
) -> Result<Vec<u8>, String> {
    let client = build_client()?;
    let url = format!(
        "{}/v1/user-service/my/tasks?deviceId={}&limit=1",
        region.api_base(),
        serial
    );
    let resp = client
        .get(&url)
        .bearer_auth(token)
        .send()
        .await
        .map_err(|e| format!("Tasks request failed: {e}"))?;
    let body: Value = resp
        .json()
        .await
        .map_err(|e| format!("Invalid tasks JSON: {e}"))?;

    let cover_url = body
        .get("hits")
        .and_then(|v| v.as_array())
        .and_then(|arr| arr.first())
        .and_then(|t| t.get("cover"))
        .and_then(|v| v.as_str())
        .filter(|s| s.starts_with("http"))
        .ok_or_else(|| "No print cover image available".to_string())?;

    let img_resp = client
        .get(cover_url)
        .send()
        .await
        .map_err(|e| format!("Cover download failed: {e}"))?;
    let bytes = img_resp
        .bytes()
        .await
        .map_err(|e| format!("Cover read failed: {e}"))?;
    Ok(bytes.to_vec())
}
