pub mod pp;
pub use pp::{pp, total_player_pp, LeaderboardRatings, ModifierRatingEntry, ModifierValues, PpBreakdown};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::env;
use std::fs;
use std::io::{self, Cursor};
use std::path::{Path, PathBuf};
use std::time::Duration;
use thiserror::Error;
use ureq::http::HeaderValue;
use ureq::unversioned::multipart::Form;
use ureq::Agent;

use crate::format::bsor::Replay;

pub const BEATLEADER_MOD_VERSION: &str = "0.9.0";
pub const BEATSABER_GAME_VERSION: &str = "1.40.8";
pub const BEATLEADER_API_URL: &str = "https://api.beatleader.com";

#[derive(Error, Debug)]
pub enum BeatLeaderError {
    #[error(transparent)]
    Io(#[from] io::Error),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
    #[error("HTTP request failed for {url}: {source}")]
    Transport {
        url: String,
        #[source]
        source: Box<ureq::Error>,
    },
    #[error("HTTP {status} for {url}: {body}")]
    HttpStatus { url: String, status: u16, body: String },
    #[error("cookie jar error: {0}")]
    Cookie(String),
    #[error("{0}")]
    InvalidResponse(String),
    #[error("no BeatLeader cookie file found at {0:?}; run `rdh-bs login` first")]
    MissingCookies(PathBuf),
    #[error("replay upload failed: {0}")]
    UploadFailed(String),
    #[error("invalid BeatLeader credentials: {0}")]
    InvalidCredentials(String),
}

pub fn user_agent() -> String {
    format_user_agent(BEATLEADER_MOD_VERSION, BEATSABER_GAME_VERSION)
}

pub fn format_user_agent(mod_ver: &str, game_ver: &str) -> String {
    format!("BeatLeader / {mod_ver} (BeatSaber/{game_ver}) (Oculus)")
}

pub fn upload_user_agent_for_bsor(bytes: &[u8]) -> String {
    match Replay::from_bytes(bytes) {
        Ok(r) if !r.info.version.trim().is_empty() && !r.info.game_version.trim().is_empty() => {
            format_user_agent(r.info.version.trim(), r.info.game_version.trim())
        }
        _ => user_agent(),
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BeatLeaderAuth {
    pub id: String,
    pub name: String,
    pub platform: String,
    pub cookie_file: PathBuf,
}

#[derive(Debug, Clone)]
pub struct BeatLeaderClient {
    config_dir: PathBuf,
    api_url: String,
}

impl Default for BeatLeaderClient {
    fn default() -> Self {
        let dir = env::var_os("RDH_BS_CONFIG_DIR")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                PathBuf::from(env::var("HOME").unwrap_or_else(|_| ".".to_string()))
                    .join(".config")
                    .join("rdh-bs")
            });
        Self::new(dir)
    }
}

impl BeatLeaderClient {
    pub fn new(config_dir: impl Into<PathBuf>) -> Self {
        Self::with_api_url(config_dir, BEATLEADER_API_URL)
    }

    pub fn with_api_url(config_dir: impl Into<PathBuf>, api_url: impl Into<String>) -> Self {
        let api_url = api_url.into().trim_end_matches('/').to_string();
        Self { config_dir: config_dir.into(), api_url }
    }

    pub fn api_url(&self) -> &str {
        &self.api_url
    }
    pub fn config_dir(&self) -> &Path {
        &self.config_dir
    }

    pub fn cookie_file(&self) -> PathBuf {
        self.config_dir.join("cookies").join("cookies.txt")
    }

    pub fn auth_file(&self) -> PathBuf {
        self.config_dir.join("auth.json")
    }

    pub fn stored_auth(&self) -> Option<BeatLeaderAuth> {
        serde_json::from_str(&fs::read_to_string(self.auth_file()).ok()?).ok()
    }

    pub fn login(&self, login: &str, password: &str, action: &str) -> Result<BeatLeaderAuth, BeatLeaderError> {
        self.authenticate(login, password, action, true)
    }

    pub fn signup(&self, login: &str, password: &str) -> Result<BeatLeaderAuth, BeatLeaderError> {
        let login = login.trim();
        let password = password.trim();
        if login.chars().filter(|c| *c != ' ').count() < 2 {
            return Err(BeatLeaderError::InvalidCredentials(
                "login must have at least 2 non-space characters".into(),
            ));
        }
        if password.chars().filter(|c| *c != ' ').count() < 8 {
            return Err(BeatLeaderError::InvalidCredentials(
                "password must have at least 8 non-space characters".into(),
            ));
        }
        self.authenticate(login, password, "signup", false)
    }

    fn authenticate(
        &self,
        login: &str,
        password: &str,
        action: &str,
        reuse_cookies: bool,
    ) -> Result<BeatLeaderAuth, BeatLeaderError> {
        let cookie_file = self.cookie_file();
        let agent = build_agent(None, &user_agent());
        if reuse_cookies {
            let _ = load_cookies(&agent, &cookie_file);
        }

        let url = format!("{}/signinoculus", self.api_url);
        let form = Form::new()
            .text("action", action)
            .text("login", login)
            .text("password", password);
        let mut resp = agent
            .post(&url)
            .header("X-BSSB", x_bssb_header())
            .send(form)
            .map_err(|e| BeatLeaderError::Transport { url: url.clone(), source: Box::new(e) })?;
        let status = resp.status().as_u16();
        let body = resp.body_mut().read_to_string().unwrap_or_default();
        if status != 200 {
            return Err(BeatLeaderError::HttpStatus { url, status, body: body.trim().to_string() });
        }
        self.refresh_with_agent(&agent, &cookie_file)
    }

    pub fn refresh_session(&self) -> Result<BeatLeaderAuth, BeatLeaderError> {
        let cookie_file = self.cookie_file();
        if !cookie_file.exists() {
            return Err(BeatLeaderError::MissingCookies(cookie_file));
        }
        let agent = build_agent(None, &user_agent());
        load_cookies(&agent, &cookie_file)?;
        self.refresh_with_agent(&agent, &cookie_file)
    }

    pub fn fetch_json(&self, path_and_query: &str) -> Result<Value, BeatLeaderError> {
        let url = if path_and_query.starts_with("http://") || path_and_query.starts_with("https://") {
            path_and_query.to_string()
        } else {
            format!("{}/{}", self.api_url, path_and_query.trim_start_matches('/'))
        };
        let agent = build_agent(Some(Duration::from_secs(30)), &user_agent());
        get_json(&agent, &url, true)
    }

    pub fn upload_file(&self, bsor_path: &Path) -> Result<Value, BeatLeaderError> {
        let bytes = fs::read(bsor_path)?;
        self.upload_bytes(&bytes)
    }

    pub fn upload_bytes(&self, bytes: &[u8]) -> Result<Value, BeatLeaderError> {
        let auth = self.refresh_session().or_else(|e| {
            if let (Ok(u), Ok(p)) = (env::var("BEATLEADER_LOGIN"), env::var("BEATLEADER_PASSWORD")) {
                self.login(&u, &p, "login")
            } else {
                Err(e)
            }
        })?;

        let agent = build_agent(Some(Duration::from_secs(240)), &upload_user_agent_for_bsor(bytes));
        load_cookies(&agent, &auth.cookie_file)?;

        let mut last_err = String::new();
        for _ in 0..3 {
            match agent
                .put(format!("{}/v2/replayoculus", self.api_url))
                .header("X-BSSB", x_bssb_header())
                .content_type("application/octet-stream")
                .send(bytes)
            {
                Ok(mut resp) => {
                    let code = resp.status().as_u16();
                    let body = resp.body_mut().read_to_string().unwrap_or_default();
                    if code == 200 {
                        let _ = save_cookies(&agent, &auth.cookie_file);
                        let parsed = serde_json::from_str(&body)
                            .unwrap_or_else(|_| serde_json::json!({ "raw": body.trim() }));
                        return Ok(parsed);
                    }
                    last_err = format!("HTTP {code}: {}", body.trim());
                    if (200..450).contains(&code) {
                        break;
                    }
                }
                Err(e) => last_err = e.to_string(),
            }
        }
        Err(BeatLeaderError::UploadFailed(last_err))
    }

    fn refresh_with_agent(&self, agent: &Agent, cookie_file: &Path) -> Result<BeatLeaderAuth, BeatLeaderError> {
        let url = format!("{}/user/modinterface", self.api_url);
        let json = get_json(agent, &url, true)?;
        let id = json["id"]
            .as_str()
            .ok_or_else(|| BeatLeaderError::InvalidResponse("user/modinterface missing player id".into()))?
            .to_string();
        let auth = BeatLeaderAuth {
            id,
            name: json["name"].as_str().unwrap_or("Player").to_string(),
            platform: json["platform"].as_str().unwrap_or("oculus").to_string(),
            cookie_file: cookie_file.to_path_buf(),
        };
        let _ = agent
            .post(format!("{}/cookieRefresh", self.api_url))
            .header("X-BSSB", x_bssb_header())
            .content_type("application/json")
            .send_empty();
        save_cookies(agent, cookie_file)?;
        fs::create_dir_all(&self.config_dir)?;
        fs::write(self.auth_file(), serde_json::to_string_pretty(&auth)?)?;
        Ok(auth)
    }
}

fn x_bssb_header() -> HeaderValue {
    HeaderValue::from_bytes("✔".as_bytes()).expect("valid X-BSSB header")
}

pub(crate) fn build_agent(timeout: Option<Duration>, user_agent: &str) -> Agent {
    Agent::config_builder()
        .user_agent(user_agent)
        .http_status_as_error(false)
        .timeout_global(timeout)
        .build()
        .into()
}

pub(crate) fn get_json(agent: &Agent, url: &str, with_bssb: bool) -> Result<Value, BeatLeaderError> {
    let mut req = agent.get(url);
    if with_bssb {
        req = req.header("X-BSSB", x_bssb_header());
    }
    let mut resp = req
        .call()
        .map_err(|e| BeatLeaderError::Transport { url: url.to_string(), source: Box::new(e) })?;
    let status = resp.status().as_u16();
    let body = resp.body_mut().read_to_string().unwrap_or_default();
    if status != 200 {
        return Err(BeatLeaderError::HttpStatus {
            url: url.to_string(),
            status,
            body: body.trim().to_string(),
        });
    }
    Ok(serde_json::from_str(&body)?)
}

fn load_cookies(agent: &Agent, path: &Path) -> Result<(), BeatLeaderError> {
    if !path.exists() {
        return Ok(());
    }
    let raw = fs::read_to_string(path)?;
    if !raw.trim().is_empty() {
        agent
            .cookie_jar_lock()
            .load_json(Cursor::new(raw.as_bytes()))
            .map_err(|e| BeatLeaderError::Cookie(e.to_string()))?;
    }
    Ok(())
}

fn save_cookies(agent: &Agent, path: &Path) -> Result<(), BeatLeaderError> {
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent)?;
    }
    let mut file = fs::File::create(path)?;
    agent
        .cookie_jar_lock()
        .save_json(&mut file)
        .map_err(|e| BeatLeaderError::Cookie(e.to_string()))?;
    Ok(())
}
