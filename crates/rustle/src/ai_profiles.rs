//! Non-secret, local configuration and native system credentials. Never send an
//! entire profile or a credential to a webview. No environment/JSON key fallback.
use crate::browser_profile::ProfileId;
use std::{
    collections::HashSet,
    fs::{self, File},
    io::{ErrorKind, Read, Write},
    path::Path,
    sync::atomic::{AtomicU64, Ordering},
};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use url::{Host, Url};

const CONFIG: &str = "ai-profiles.json";
const MAX_CONFIG_BYTES: u64 = 128 * 1024;
const MAX_PROFILES: usize = 64;
static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
pub enum ProviderType {
    #[serde(rename = "openai_compat")]
    OpenAiCompat,
    #[serde(rename = "anthropic")]
    Anthropic,
    #[serde(rename = "gemini")]
    Gemini,
    #[serde(rename = "ollama")]
    Ollama,
}

impl ProviderType {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::OpenAiCompat => "openai_compat",
            Self::Anthropic => "anthropic",
            Self::Gemini => "gemini",
            Self::Ollama => "ollama",
        }
    }
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct AiProfile {
    pub id: String,
    pub name: String,
    pub provider_type: ProviderType,
    pub base_url: String,
    pub model: String,
    pub max_context_chars: usize,
    /// Reserved metadata; never grants capabilities or authorizes sending data.
    pub agent_enabled: bool,
    #[serde(default = "yes")]
    pub stream: bool,
}

fn yes() -> bool {
    true
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct ProfilesFile {
    profiles: Vec<AiProfile>,
}

fn local_default() -> AiProfile {
    AiProfile {
        id: "ollama-local".into(),
        name: "Ollama (local)".into(),
        provider_type: ProviderType::Ollama,
        base_url: "http://127.0.0.1:11434".into(),
        model: "qwen2.5:7b".into(),
        max_context_chars: 8000,
        agent_enabled: false,
        stream: true,
    }
}

fn valid_id(id: &str) -> bool {
    let alnum = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit();
    (1..=64).contains(&id.len())
        && id.bytes().next().is_some_and(alnum)
        && id.bytes().all(|b| alnum(b) || matches!(b, b'-' | b'_'))
}

fn loopback(url: &Url) -> bool {
    match url.host() {
        Some(Host::Ipv4(ip)) => ip.is_loopback(),
        Some(Host::Ipv6(ip)) => ip.is_loopback(),
        Some(Host::Domain("localhost")) => true,
        _ => false,
    }
}

fn canonical_endpoint(kind: ProviderType, raw: &str) -> Result<String, String> {
    const INVALID: &str = "Invalid provider base_url; use an HTTP(S) base without credentials, query, fragment, or ambiguous path.";
    if raw.is_empty()
        || raw.len() > 2048
        || !raw.bytes().all(|c| c.is_ascii_graphic())
        || raw.contains(['@', '?', '#', '%', '\\'])
    {
        return Err(INVALID.into());
    }
    let (_, tail) = raw.split_once("://").ok_or(INVALID)?;
    if tail.is_empty() || tail.starts_with('/') || tail.split('/').any(|s| matches!(s, "." | ".."))
    {
        return Err(INVALID.into());
    }
    let mut url = Url::parse(raw).map_err(|_| INVALID)?;
    if !matches!(url.scheme(), "http" | "https")
        || url.host().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || url.path().contains("//")
    {
        return Err(INVALID.into());
    }
    // Do not rely on DNS or a hosts file to decide where "localhost" sends data.
    if matches!(url.host(), Some(Host::Domain("localhost"))) {
        url.set_host(Some("127.0.0.1")).map_err(|_| INVALID)?;
    }
    let path = url.path().trim_end_matches('/');
    match kind {
        ProviderType::OpenAiCompat if url.scheme() == "https" || loopback(&url) => {}
        ProviderType::Anthropic if url.origin().ascii_serialization() == "https://api.anthropic.com"
            && matches!(path, "" | "/v1") => { url.set_path("/v1"); }
        ProviderType::Gemini if url.origin().ascii_serialization() == "https://generativelanguage.googleapis.com"
            && matches!(path, "" | "/v1beta") => { url.set_path("/v1beta"); }
        ProviderType::Ollama if loopback(&url) && path.is_empty() => {}
        _ => return Err("Provider endpoint not allowed: OpenAI-compatible requires HTTPS (except loopback); Ollama requires a loopback origin; Anthropic and Gemini require their official endpoint.".into()),
    }
    Ok(url.as_str().trim_end_matches('/').to_owned())
}

pub fn validate_and_canonicalize(profiles: &mut [AiProfile]) -> Result<(), String> {
    if profiles.len() > MAX_PROFILES {
        return Err("Too many AI profiles (maximum 64).".into());
    }
    let mut ids = HashSet::new();
    for profile in profiles {
        if !valid_id(&profile.id) || !ids.insert(profile.id.clone()) {
            return Err("Invalid or duplicate profile id.".into());
        }
        let name_len = profile.name.chars().count();
        if !(1..=80).contains(&name_len)
            || profile.name.trim() != profile.name
            || profile.name.chars().any(|c| {
                c.is_control() || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
            })
        {
            return Err("Invalid profile display name.".into());
        }
        let model = profile.model.as_str();
        if model.is_empty()
            || model.len() > 256
            || !model
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b':' | b'/'))
            || !model.split('/').all(|s| !matches!(s, "" | "." | ".."))
            || (profile.provider_type == ProviderType::Gemini && model.contains(['/', ':']))
        {
            return Err("Invalid model id; for Gemini use a bare model name.".into());
        }
        if profile.max_context_chars > 100_000 {
            return Err("max_context_chars must be between 0 and 100000.".into());
        }
        profile.base_url = canonical_endpoint(profile.provider_type, &profile.base_url)?;
    }
    Ok(())
}

fn parse(bytes: &[u8]) -> Result<Vec<AiProfile>, String> {
    // Do not include serde errors: a malformed or unknown field may contain a secret.
    let mut file: ProfilesFile = serde_json::from_slice(bytes)
        .map_err(|_| "Invalid ai-profiles.json schema; API keys are not config fields.")?;
    validate_and_canonicalize(&mut file.profiles)?;
    Ok(file.profiles)
}

pub fn save_profiles(state_dir: &Path, profiles: &[AiProfile]) -> Result<Vec<AiProfile>, String> {
    let mut clean = profiles.to_vec();
    validate_and_canonicalize(&mut clean)?;
    crate::storage::check_directory(state_dir, true).map_err(|_| {
        "Invalid profile directory (not a directory, symlink, or traversal).".to_owned()
    })?;
    let path = state_dir.join(CONFIG);
    crate::storage::check_file(&path)
        .map_err(|_| "ai-profiles.json must be a regular file.".to_owned())?;
    let bytes = serde_json::to_vec_pretty(&ProfilesFile {
        profiles: clean.clone(),
    })
    .map_err(|_| "Cannot serialize AI profiles.")?;
    if bytes.len() as u64 + 1 > MAX_CONFIG_BYTES {
        return Err("ai-profiles.json exceeds 128 KiB.".into());
    }
    let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let temp_path = state_dir.join(format!(".ai-profiles-{}-{seq}.tmp", std::process::id()));
    let mut temp = crate::storage::create_private_file(&temp_path)
        .map_err(|_| "Cannot write temporary ai-profiles.json.")?;
    let write = (|| -> std::io::Result<()> {
        temp.write_all(&bytes)?;
        temp.write_all(b"\n")?;
        temp.sync_all()?;
        drop(temp);
        fs::rename(&temp_path, &path)
    })();
    if write.is_err() {
        let _ = fs::remove_file(&temp_path);
        return Err("Cannot save ai-profiles.json.".into());
    }
    Ok(clean)
}

pub fn load_profiles(state_dir: &Path) -> Result<Vec<AiProfile>, String> {
    match crate::storage::check_directory(state_dir, false) {
        Ok(()) => {}
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(vec![local_default()]),
        Err(_) => {
            return Err(
                "Invalid profile directory (not a directory, symlink, or traversal).".into(),
            );
        }
    }
    let config = state_dir.join(CONFIG);
    let metadata = match fs::symlink_metadata(&config) {
        Ok(m) => m,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(vec![local_default()]),
        Err(_) => return Err("Cannot inspect ai-profiles.json.".into()),
    };
    if !metadata.is_file() || metadata.len() > MAX_CONFIG_BYTES {
        return Err("ai-profiles.json must be a regular, non-symlink file up to 128 KiB.".into());
    }
    let mut bytes = Vec::new();
    File::open(config)
        .and_then(|f| f.take(MAX_CONFIG_BYTES + 1).read_to_end(&mut bytes))
        .map_err(|_| "Cannot read ai-profiles.json.")?;
    if bytes.len() as u64 > MAX_CONFIG_BYTES {
        return Err("ai-profiles.json exceeds 128 KiB.".into());
    }
    parse(&bytes)
}

#[derive(Clone, Eq, Hash, PartialEq)]
struct CredentialScope {
    service: String,
    account: String,
}
impl CredentialScope {
    fn new(p: &AiProfile, browser: ProfileId) -> Result<Self, String> {
        if !valid_id(&p.id) {
            return Err("Invalid profile id.".into());
        }
        // Defend this boundary even for a profile constructed directly by native code.
        let url = canonical_endpoint(p.provider_type, &p.base_url)?;
        if p.provider_type == ProviderType::Ollama || url.starts_with("http:") {
            return Err("This local profile is keyless.".into());
        }
        let mut sha = Sha256::new();
        sha.update(b"rustle-keyring-endpoint-v1\0");
        sha.update(p.provider_type.as_str().as_bytes());
        sha.update([0]);
        sha.update(url.as_bytes());
        let mut account = String::from("endpoint-");
        use std::fmt::Write as _;
        for b in sha.finalize() {
            write!(&mut account, "{b:02x}").expect("String write");
        }
        Ok(Self {
            service: match browser {
                ProfileId::Default => format!("browser-ai-profile-{}", p.id),
                ProfileId::Named(_) => format!("rustle-browser-{browser}-ai-{}", p.id),
            },
            account,
        })
    }
}

const NO_VAULT: &str =
    "В этой сборке нет защищённого хранилища API-ключей. Выберите локальную модель без ключа.";

const HAS_VAULT: bool = cfg!(any(target_os = "macos", target_os = "windows"));

/// A compile-time native capability on our trusted, embedded AI panel only.
pub(crate) fn panel_html() -> String {
    let html = include_str!("../assets/ai.html");
    if HAS_VAULT {
        html.to_owned()
    } else {
        html.replacen(
            r#"data-credential-storage="native""#,
            r#"data-credential-storage="unavailable""#,
            1,
        )
    }
}

trait SecretStore {
    fn read(&self, scope: &CredentialScope) -> Result<Option<String>, String>;
    fn write(&self, scope: &CredentialScope, secret: &str) -> Result<(), String>;
    fn delete(&self, scope: &CredentialScope) -> Result<(), String>;
}

struct NativeStore;
#[cfg(any(target_os = "macos", target_os = "windows"))]
impl NativeStore {
    fn entry(scope: &CredentialScope) -> Result<keyring::Entry, String> {
        keyring::Entry::new(&scope.service, &scope.account)
            .map_err(|_| "Cannot open the system credential store.".into())
    }
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
impl SecretStore for NativeStore {
    fn read(&self, scope: &CredentialScope) -> Result<Option<String>, String> {
        match Self::entry(scope)?.get_password() {
            Ok(key) => Ok(Some(key)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(_) => {
                Err("Cannot read the system credential store (locked or unavailable).".into())
            }
        }
    }
    fn write(&self, scope: &CredentialScope, secret: &str) -> Result<(), String> {
        Self::entry(scope)?
            .set_password(secret)
            .map_err(|_| "Cannot save to the system credential store.".into())
    }
    fn delete(&self, scope: &CredentialScope) -> Result<(), String> {
        match Self::entry(scope)?.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(_) => Err("Cannot delete from the system credential store.".into()),
        }
    }
}

// keyring's default mock backend on unsupported platforms is NEVER used.
#[cfg(not(any(target_os = "macos", target_os = "windows")))]
impl SecretStore for NativeStore {
    fn read(&self, _: &CredentialScope) -> Result<Option<String>, String> {
        Err(NO_VAULT.into())
    }
    fn write(&self, _: &CredentialScope, _: &str) -> Result<(), String> {
        Err(NO_VAULT.into())
    }
    fn delete(&self, _: &CredentialScope) -> Result<(), String> {
        Err(NO_VAULT.into())
    }
}

fn valid_secret(key: &str) -> bool {
    // Avoid HTTP header injection, accidental multiline input, and oversized entries.
    // Windows stores UTF-16 credentials (2560-byte blob limit).
    !key.is_empty() && key.len() <= 1280 && key.bytes().all(|b| b.is_ascii_graphic())
}

fn read_key(
    p: &AiProfile,
    browser: ProfileId,
    store: &impl SecretStore,
) -> Result<Option<String>, String> {
    let base = canonical_endpoint(p.provider_type, &p.base_url)?;
    if p.provider_type == ProviderType::Ollama || base.starts_with("http:") {
        return Ok(None);
    }
    match store.read(&CredentialScope::new(p, browser)?)? {
        Some(key) if valid_secret(&key) => Ok(Some(key)),
        Some(_) => {
            Err("Invalid key in system credential store; replace it using --ai-key set.".into())
        }
        None if p.provider_type == ProviderType::OpenAiCompat
            && Url::parse(&base).is_ok_and(|u| loopback(&u)) =>
        {
            Ok(None)
        }
        None => Err("No key for this profile and endpoint. Run --ai-key set PROFILE.".into()),
    }
}

/// Call from a Rust background worker only, never on a webview IPC key request.
pub fn get_key(p: &AiProfile, browser: ProfileId) -> Result<Option<String>, String> {
    if !HAS_VAULT && !requires_key(p) {
        canonical_endpoint(p.provider_type, &p.base_url)?;
        return Ok(None);
    }
    read_key(p, browser, &NativeStore)
}

pub fn requires_key(p: &AiProfile) -> bool {
    if p.provider_type == ProviderType::Ollama {
        return false;
    }
    let Ok(base) = canonical_endpoint(p.provider_type, &p.base_url) else {
        return true;
    };
    if base.starts_with("http:") {
        return false;
    }
    !(p.provider_type == ProviderType::OpenAiCompat
        && Url::parse(&base).is_ok_and(|u| loopback(&u)))
}

pub fn has_key(p: &AiProfile, browser: ProfileId) -> bool {
    let Ok(scope) = CredentialScope::new(p, browser) else {
        return false;
    };
    matches!(NativeStore.read(&scope), Ok(Some(key)) if valid_secret(&key))
}

pub fn set_key(p: &AiProfile, browser: ProfileId, key: &str) -> Result<(), String> {
    let scope = CredentialScope::new(p, browser)?;
    if !valid_secret(key) {
        return Err("Invalid key; nothing saved.".into());
    }
    NativeStore.write(&scope, key)
}

pub fn delete_key(p: &AiProfile, browser: ProfileId) -> Result<(), String> {
    let scope = CredentialScope::new(p, browser)?;
    NativeStore.delete(&scope)
}

/// `args` excludes the binary name. Never accept a key via CLI arguments/pipes.
/// The only input path for a secret is the operating system's hidden TTY prompt.
pub fn run_key_command(args: &[String], state_dir: &Path) -> Result<bool, String> {
    if !args.first().is_some_and(|arg| arg == "--ai-key") {
        return Ok(false);
    }
    let [_, cmd, id] = args else {
        return Err("Use --ai-key set PROFILE or --ai-key delete PROFILE; never supply a key as an argument.".into());
    };
    if !matches!(cmd.as_str(), "set" | "delete") {
        return Err("Expected --ai-key set PROFILE or --ai-key delete PROFILE.".into());
    }
    // Never solicit a password when the build cannot store it securely.
    if !HAS_VAULT {
        return Err(NO_VAULT.into());
    }
    let p = load_profiles(state_dir)?
        .into_iter()
        .find(|p| p.id == *id)
        .ok_or("Unknown profile id.")?;
    let scope = CredentialScope::new(&p, ProfileId::Default)?;
    if cmd == "delete" {
        NativeStore.delete(&scope)?;
    } else {
        let key = rpassword::prompt_password(format!(
            "API key for {} at {} (input hidden): ",
            p.id, p.base_url
        ))
        .map_err(|_| "A local interactive terminal is required for hidden key entry.")?;
        if !valid_secret(&key) {
            return Err("Invalid key; nothing saved.".into());
        }
        NativeStore.write(&scope, &key)?;
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};
    use std::cell::{Cell, RefCell};
    use std::collections::HashMap;

    fn row() -> Value {
        json!({
            "id":"sample", "name":"My instance", "provider_type":"openai_compat",
            "base_url":"https://ai.example/v1", "model":"org/model:small",
            "max_context_chars":101, "agent_enabled":false
        })
    }
    fn rows(entries: Vec<Value>) -> Result<Vec<AiProfile>, String> {
        parse(&serde_json::to_vec(&json!({"profiles":entries})).unwrap())
    }
    fn profile() -> AiProfile {
        rows(vec![row()]).unwrap().remove(0)
    }

    #[test]
    fn panel_advertises_the_compiled_vault() {
        let html = panel_html();
        let marker = if HAS_VAULT { "native" } else { "unavailable" };
        assert!(html.contains(&format!(r#"data-credential-storage="{marker}""#)));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_never_prompts_for_a_key_without_a_vault() {
        let args = ["--ai-key", "set", "sample"].map(str::to_owned);
        assert_eq!(
            run_key_command(&args, Path::new("unused")).unwrap_err(),
            NO_VAULT
        );
        assert_eq!(get_key(&local_default(), ProfileId::Default).unwrap(), None);
        assert_eq!(
            set_key(&profile(), ProfileId::Default, "fixture").unwrap_err(),
            NO_VAULT
        );
    }

    #[test]
    fn schema_is_strict_and_bounded() {
        let p = profile();
        assert!(p.stream && !p.agent_enabled);
        assert_eq!(p.max_context_chars, 101);
        assert_eq!(p.model, "org/model:small");
        assert!(rows(vec![]).unwrap().is_empty());
        assert!(rows(vec![row(), row()]).is_err());
        for (field, bad) in [
            ("id", json!("../bad")),
            ("id", json!("A")),
            ("id", json!("_prefix")),
            ("name", json!("a\u{202e}b")),
            ("model", json!("a/../../b")),
            ("max_context_chars", json!(100_001)),
            ("max_context_chars", json!(-5)),
            ("stream", json!("yes")),
            ("api_key", json!("fixture-only")),
            ("provider_type", json!("other")),
            ("agent_enabled", json!(1)),
        ] {
            let mut p = row();
            p[field] = bad;
            let error = rows(vec![p]).unwrap_err();
            assert!(!error.contains("fixture-only"));
        }
        let mut p = row();
        p["max_context_chars"] = json!(0);
        p["stream"] = json!(false);
        assert!(!rows(vec![p]).unwrap()[0].stream);
        let duplicate_field = br#"{"profiles":[],"profiles":[]}"#;
        assert!(parse(duplicate_field).is_err());
        assert!(parse(br#"{"api_key":"secret","profiles":[]}"#).is_err());
    }

    #[test]
    fn endpoints_canonicalize_without_permitting_ambiguous_destinations() {
        use ProviderType::*;
        assert_eq!(
            canonical_endpoint(Anthropic, "https://API.Anthropic.COM:443/").unwrap(),
            "https://api.anthropic.com/v1"
        );
        assert_eq!(
            canonical_endpoint(Gemini, "https://generativelanguage.googleapis.com/v1beta/")
                .unwrap(),
            "https://generativelanguage.googleapis.com/v1beta"
        );
        assert_eq!(
            canonical_endpoint(Ollama, "http://LOCALHOST:11434/").unwrap(),
            "http://127.0.0.1:11434"
        );
        assert_eq!(
            canonical_endpoint(Ollama, "http://[::1]:11434").unwrap(),
            "http://[::1]:11434"
        );
        assert_eq!(
            canonical_endpoint(OpenAiCompat, "https://AI.example/prefix/v1/").unwrap(),
            "https://ai.example/prefix/v1"
        );
        assert!(canonical_endpoint(OpenAiCompat, "http://127.0.0.1:8181/v1").is_ok());
        for (kind, url) in [
            (Anthropic, "https://api.anthropic.com.attacker.example/v1"),
            (Anthropic, "https://api.anthropic.com:9443/v1"),
            (Anthropic, "https://api.anthropic.com/other"),
            (
                Gemini,
                "https://generativelanguage.googleapis.com:9443/v1beta",
            ),
            (Ollama, "https://private.lan"),
            (Ollama, "http://localhost.evil"),
            (Ollama, "http://localhost:11434/api"),
            (OpenAiCompat, "http://api.openai.com/v1"),
            (OpenAiCompat, "https://user:pass@ai.example"),
            (OpenAiCompat, "https://@ai.example"),
            (OpenAiCompat, "https://ai.example/v1?key=fixture"),
            (OpenAiCompat, "https://ai.example/v1#abc"),
            (OpenAiCompat, "file:///a"),
            (OpenAiCompat, "https://ai.example/a/../v1"),
            (OpenAiCompat, "https://ai.example/%2e%2e/v1"),
            (OpenAiCompat, "https://ai.example/a//b"),
            (OpenAiCompat, "https://ai.example/\na"),
            (OpenAiCompat, "https:///ambiguous.example"),
            (OpenAiCompat, "https://ai.example\\a"),
        ] {
            assert!(canonical_endpoint(kind, url).is_err(), "{url}");
        }
        let mut p = row();
        p["provider_type"] = json!("gemini");
        p["base_url"] = json!("https://generativelanguage.googleapis.com");
        assert!(rows(vec![p]).is_err()); // a Gemini model must be a bare URL-safe name
    }

    #[derive(Default)]
    struct Memory {
        keys: RefCell<HashMap<CredentialScope, String>>,
        reads: Cell<usize>,
    }
    impl SecretStore for Memory {
        fn read(&self, scope: &CredentialScope) -> Result<Option<String>, String> {
            self.reads.set(self.reads.get() + 1);
            Ok(self.keys.borrow().get(scope).cloned())
        }
        fn write(&self, scope: &CredentialScope, key: &str) -> Result<(), String> {
            self.keys.borrow_mut().insert(scope.clone(), key.into());
            Ok(())
        }
        fn delete(&self, scope: &CredentialScope) -> Result<(), String> {
            self.keys.borrow_mut().remove(scope);
            Ok(())
        }
    }

    #[test]
    fn key_binds_to_profile_id_provider_and_exact_endpoint() {
        let store = Memory::default();
        let mut p = profile();
        let scope = CredentialScope::new(&p, ProfileId::Default).unwrap();
        assert_eq!(scope.service, "browser-ai-profile-sample");
        assert!(read_key(&p, ProfileId::Default, &store).is_err());
        store.write(&scope, "fixture-only").unwrap();
        assert_eq!(
            read_key(&p, ProfileId::Default, &store).unwrap().as_deref(),
            Some("fixture-only")
        );
        p.base_url = "https://AI.EXAMPLE:443/v1/".into();
        assert_eq!(
            read_key(&p, ProfileId::Default, &store).unwrap().as_deref(),
            Some("fixture-only")
        );
        for endpoint in [
            "https://other.example/v1",
            "https://ai.example/v2",
            "https://ai.example:8443/v1",
        ] {
            p.base_url = endpoint.into();
            assert!(read_key(&p, ProfileId::Default, &store).is_err());
        }
        p = profile();
        p.id = "other".into();
        assert!(read_key(&p, ProfileId::Default, &store).is_err());
        p = profile();
        p.base_url = "https://api.anthropic.com/v1".into();
        store
            .write(
                &CredentialScope::new(&p, ProfileId::Default).unwrap(),
                "other-fixture",
            )
            .unwrap();
        p.provider_type = ProviderType::Anthropic;
        assert!(read_key(&p, ProfileId::Default, &store).is_err());
        store.delete(&scope).unwrap();
        assert!(read_key(&profile(), ProfileId::Default, &store).is_err());
    }

    #[test]
    fn named_browser_vault_namespaces_do_not_read_or_overwrite_each_other() {
        let store = Memory::default();
        let p = profile();
        let a = ProfileId::Named([1; 16]);
        let b = ProfileId::Named([2; 16]);
        let defaults = CredentialScope::new(&p, ProfileId::Default).unwrap();
        let left = CredentialScope::new(&p, a).unwrap();
        let right = CredentialScope::new(&p, b).unwrap();
        assert_eq!(defaults.service, "browser-ai-profile-sample");
        assert_ne!(left.service, right.service);
        assert_ne!(left.service, defaults.service);
        assert_eq!(left.account, right.account);
        store.write(&defaults, "old-fake").unwrap();
        store.write(&left, "left-fake").unwrap();
        assert!(read_key(&p, b, &store).is_err());
        assert_eq!(
            read_key(&p, a, &store).unwrap().as_deref(),
            Some("left-fake")
        );
        assert_eq!(
            read_key(&p, ProfileId::Default, &store).unwrap().as_deref(),
            Some("old-fake")
        );
        store.delete(&right).unwrap();
        assert_eq!(
            read_key(&p, a, &store).unwrap().as_deref(),
            Some("left-fake")
        );
    }

    #[test]
    fn local_keyless_profiles_never_touch_vault_and_secrets_are_not_echoed() {
        let store = Memory::default();
        for p in [
            local_default(),
            AiProfile {
                base_url: "http://127.0.0.1:8000/v1".into(),
                ..profile()
            },
        ] {
            assert!(read_key(&p, ProfileId::Default, &store).unwrap().is_none());
            assert!(CredentialScope::new(&p, ProfileId::Default).is_err());
        }
        assert_eq!(store.reads.get(), 0);
        let p = profile();
        let scope = CredentialScope::new(&p, ProfileId::Default).unwrap();
        store.write(&scope, "test-secret\r\n").unwrap();
        assert!(
            !read_key(&p, ProfileId::Default, &store)
                .unwrap_err()
                .contains("test-secret")
        );
        assert!(!valid_secret(""));
        assert!(!valid_secret(&"a".repeat(1281)));
        let args = ["--ai-key", "set", "sample", "test-secret"].map(String::from);
        assert!(
            !run_key_command(&args, Path::new("never-opened"))
                .unwrap_err()
                .contains("test-secret")
        );
        assert!(!run_key_command(&[], Path::new("never-opened")).unwrap());
    }

    #[test]
    fn config_persists_without_touching_real_profiles_or_vault() {
        use std::time::{SystemTime, UNIX_EPOCH};
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .nth(2)
            .unwrap()
            .join("target");
        fs::create_dir_all(&root).unwrap();
        let dir = root.join(format!(
            "rustle-stage4-profile-test-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&dir).unwrap();
        let conf = dir.join(CONFIG);
        let default = load_profiles(&dir).unwrap();
        assert_eq!(default, vec![local_default()]);
        assert!(!conf.exists());
        fs::write(
            &conf,
            serde_json::to_vec(&json!({"profiles":[row()]})).unwrap(),
        )
        .unwrap();
        assert_eq!(load_profiles(&dir).unwrap(), vec![profile()]);
        assert_eq!(load_profiles(&dir).unwrap(), vec![profile()]);
        fs::write(&conf, vec![b' '; MAX_CONFIG_BYTES as usize + 1]).unwrap();
        assert!(load_profiles(&dir).is_err());
        fs::remove_file(&conf).unwrap();
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(dir.join("absent"), &conf).unwrap();
            assert!(load_profiles(&dir).is_err());
            fs::remove_file(&conf).unwrap();
        }
        let saved = save_profiles(&dir, &[local_default(), profile()]).unwrap();
        assert_eq!(load_profiles(&dir).unwrap(), saved);
        assert!(!requires_key(&local_default()));
        assert!(requires_key(&profile()));
        assert!(
            save_profiles(
                &dir,
                &[AiProfile {
                    id: "../bad".into(),
                    ..profile()
                }]
            )
            .is_err()
        );
        fs::remove_dir_all(&dir).unwrap();
    }
}
