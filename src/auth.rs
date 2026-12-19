use crate::config::Session;
use crate::net::describe_err;
use serde_json::json;
use std::thread::sleep;
use std::time::Duration;

/// Public client id used for the Microsoft device-code flow.
/// Swap it for your own Azure app id in Settings if you like.
pub const DEFAULT_CLIENT_ID: &str = "c36a9fb6-4f2a-41ff-90bd-ae7cc92031eb";

const DEVICE_CODE_URL: &str = "https://login.microsoftonline.com/consumers/oauth2/v2.0/devicecode";
const TOKEN_URL: &str = "https://login.microsoftonline.com/consumers/oauth2/v2.0/token";
const SCOPE: &str = "XboxLive.signin offline_access";

pub fn sanitize_name(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_')
        .take(16)
        .collect();
    if cleaned.len() >= 3 {
        cleaned
    } else {
        "Player".to_string()
    }
}

/// Offline-mode session: deterministic UUID v3 derived from the player name.
pub fn offline_session(name: &str) -> Session {
    let name = sanitize_name(name);
    let digest = md5::compute(format!("OfflinePlayer:{name}").as_bytes());
    let mut bytes = digest.0;
    bytes[6] = (bytes[6] & 0x0f) | 0x30;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let h = hex::encode(bytes);
    let uuid = format!(
        "{}-{}-{}-{}-{}",
        &h[0..8],
        &h[8..12],
        &h[12..16],
        &h[16..20],
        &h[20..32]
    );
    Session {
        name,
        uuid,
        access_token: "0".to_string(),
        refresh_token: String::new(),
        user_type: "legacy".to_string(),
        xuid: String::new(),
    }
}

pub struct DeviceCode {
    pub device_code: String,
    pub user_code: String,
    pub verification_uri: String,
    pub interval: u64,
    pub expires_in: u64,
}

pub fn start_device_code(agent: &ureq::Agent, client_id: &str) -> Result<DeviceCode, String> {
    let resp = agent
        .post(DEVICE_CODE_URL)
        .send_form(&[("client_id", client_id), ("scope", SCOPE)])
        .map_err(|e| format!("Microsoft login start failed: {}", describe_err(&e)))?;
    let v: serde_json::Value = resp.into_json().map_err(|e| e.to_string())?;
    let device_code = v["device_code"].as_str().unwrap_or("").to_string();
    if device_code.is_empty() {
        return Err("Microsoft did not return a device code. Check the client id in Settings.".into());
    }
    Ok(DeviceCode {
        device_code,
        user_code: v["user_code"].as_str().unwrap_or("").to_string(),
        verification_uri: v["verification_uri"]
            .as_str()
            .unwrap_or("https://www.microsoft.com/link")
            .to_string(),
        interval: v["interval"].as_u64().unwrap_or(5),
        expires_in: v["expires_in"].as_u64().unwrap_or(900),
    })
}

enum Poll {
    Pending,
    SlowDown,
    Ready {
        access_token: String,
        refresh_token: String,
    },
}

fn poll_device_token(
    agent: &ureq::Agent,
    client_id: &str,
    device_code: &str,
) -> Result<Poll, String> {
    let res = agent.post(TOKEN_URL).send_form(&[
        (
            "grant_type",
            "urn:ietf:params:oauth:grant-type:device_code",
        ),
        ("client_id", client_id),
        ("device_code", device_code),
    ]);
    match res {
        Ok(resp) => {
            let v: serde_json::Value = resp.into_json().map_err(|e| e.to_string())?;
            let access = v["access_token"].as_str().unwrap_or("").to_string();
            if access.is_empty() {
                return Err("Microsoft returned no access token.".into());
            }
            Ok(Poll::Ready {
                access_token: access,
                refresh_token: v["refresh_token"].as_str().unwrap_or("").to_string(),
            })
        }
        Err(ureq::Error::Status(_, resp)) => {
            let v: serde_json::Value = resp.into_json().unwrap_or(serde_json::Value::Null);
            match v["error"].as_str().unwrap_or("") {
                "authorization_pending" => Ok(Poll::Pending),
                "slow_down" => Ok(Poll::SlowDown),
                "expired_token" => Err("The login code expired. Press sign-in again.".into()),
                "authorization_declined" => Err("Microsoft sign-in was declined.".into()),
                other => Err(format!(
                    "Microsoft sign-in failed: {}",
                    if other.is_empty() { "unknown error" } else { other }
                )),
            }
        }
        Err(e) => Err(format!("Microsoft sign-in failed: {}", describe_err(&e))),
    }
}

/// Blocks until the user finishes signing in (or the code expires), then
/// exchanges the Microsoft token for a Minecraft session.
pub fn wait_for_login(
    agent: &ureq::Agent,
    client_id: &str,
    dc: &DeviceCode,
) -> Result<Session, String> {
    let mut interval = dc.interval.max(1);
    let mut waited = 0u64;
    loop {
        sleep(Duration::from_secs(interval));
        waited += interval;
        if waited > dc.expires_in + 30 {
            return Err("Microsoft sign-in timed out. Press sign-in again.".into());
        }
        match poll_device_token(agent, client_id, &dc.device_code)? {
            Poll::Pending => {}
            Poll::SlowDown => interval += 2,
            Poll::Ready {
                access_token,
                refresh_token,
            } => return finish_ms_login(agent, &access_token, &refresh_token),
        }
    }
}

pub fn refresh_ms_login(
    agent: &ureq::Agent,
    client_id: &str,
    refresh_token: &str,
) -> Result<Session, String> {
    let resp = agent
        .post(TOKEN_URL)
        .send_form(&[
            ("grant_type", "refresh_token"),
            ("client_id", client_id),
            ("refresh_token", refresh_token),
            ("scope", SCOPE),
        ])
        .map_err(|e| format!("token refresh failed: {}", describe_err(&e)))?;
    let v: serde_json::Value = resp.into_json().map_err(|e| e.to_string())?;
    let access = v["access_token"]
        .as_str()
        .ok_or("token refresh returned no access token")?;
    let new_refresh = v["refresh_token"].as_str().unwrap_or(refresh_token);
    finish_ms_login(agent, access, new_refresh)
}

/// Xbox Live -> XSTS -> Minecraft services -> profile.
pub fn finish_ms_login(
    agent: &ureq::Agent,
    ms_access: &str,
    ms_refresh: &str,
) -> Result<Session, String> {
    let xbl_resp = agent
        .post("https://user.auth.xboxlive.com/user/authenticate")
        .set("Accept", "application/json")
        .send_json(json!({
            "Properties": {
                "AuthMethod": "Rps",
                "SiteName": "user.auth.xboxlive.com",
                "RpsTicket": format!("d={ms_access}")
            },
            "RelyingParty": "http://auth.xboxlive.com",
            "TokenType": "JWT"
        }))
        .map_err(|e| format!("Xbox Live auth failed: {}", describe_err(&e)))?;
    let xbl: serde_json::Value = xbl_resp.into_json().map_err(|e| e.to_string())?;
    let xbl_token = xbl["Token"]
        .as_str()
        .ok_or("Xbox Live returned no token")?
        .to_string();
    let uhs = xbl["DisplayClaims"]["xui"][0]["uhs"]
        .as_str()
        .unwrap_or("")
        .to_string();

    let xsts_res = agent
        .post("https://xsts.auth.xboxlive.com/xsts/authorize")
        .set("Accept", "application/json")
        .send_json(json!({
            "Properties": { "SandboxId": "RETAIL", "UserTokens": [xbl_token] },
            "RelyingParty": "rp://api.minecraftservices.com/",
            "TokenType": "JWT"
        }));
    let xsts: serde_json::Value = match xsts_res {
        Ok(r) => r.into_json().map_err(|e| e.to_string())?,
        Err(ureq::Error::Status(code, resp)) => {
            let body: serde_json::Value = resp.into_json().unwrap_or(serde_json::Value::Null);
            let xerr = body["XErr"].as_u64().unwrap_or(0);
            return Err(match xerr {
                2148916233 => {
                    "This Microsoft account has no Xbox profile. Create one at xbox.com, then retry."
                        .into()
                }
                2148916238 => {
                    "Child accounts must be added to a Microsoft family before they can sign in."
                        .to_string()
                }
                _ => {
                    let extra = if xerr != 0 {
                        format!(", XErr {xerr}")
                    } else {
                        String::new()
                    };
                    format!("Xbox Live sign-in failed (HTTP {code}{extra}).")
                }
            });
        }
        Err(e) => return Err(format!("Xbox Live sign-in failed: {}", describe_err(&e))),
    };
    let xsts_token = xsts["Token"]
        .as_str()
        .ok_or("Xbox Live returned no XSTS token")?
        .to_string();
    let xuid = xsts["DisplayClaims"]["xui"][0]["xid"]
        .as_str()
        .unwrap_or("")
        .to_string();

    let mc_resp = agent
        .post("https://api.minecraftservices.com/authentication/login_with_xbox")
        .set("Accept", "application/json")
        .send_json(json!({ "identityToken": format!("XBL3.0 x={uhs};{xsts_token}") }))
        .map_err(|e| format!("Minecraft services login failed: {}", describe_err(&e)))?;
    let mc: serde_json::Value = mc_resp.into_json().map_err(|e| e.to_string())?;
    let access = mc["access_token"]
        .as_str()
        .ok_or("Minecraft services returned no access token")?
        .to_string();

    let profile = agent
        .get("https://api.minecraftservices.com/minecraft/profile")
        .set("Authorization", &format!("Bearer {access}"))
        .call()
        .map_err(|e| match e {
            ureq::Error::Status(404, _) => {
                "This Microsoft account does not own Minecraft: Java Edition.".to_string()
            }
            other => format!("Profile lookup failed: {}", describe_err(&other)),
        })?;
    let p: serde_json::Value = profile.into_json().map_err(|e| e.to_string())?;
    let name = p["name"]
        .as_str()
        .ok_or("Minecraft profile has no name")?
        .to_string();
    let id = p["id"]
        .as_str()
        .ok_or("Minecraft profile has no id")?
        .to_string();

    Ok(Session {
        name,
        uuid: id,
        access_token: access,
        refresh_token: ms_refresh.to_string(),
        user_type: "msa".to_string(),
        xuid,
    })
}
