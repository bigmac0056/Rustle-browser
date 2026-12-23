//! Background EasyList/EasyPrivacy refresh and immutable rule generations.
//! Disk integrity checks detect corruption, not a local adversary. Never call
//! Engine::deserialize on a disk blob: adblock 0.13.7 skips same-version
//! FlatBuffer verification. Reparse bounded raw text on startup instead.
#[cfg(any(not(target_os = "linux"), test))]
use adblock::request::Request;
use adblock::{
    Engine,
    content_blocking::CbType,
    lists::{FilterSet, ParseOptions},
};
#[cfg(any(target_os = "macos", target_os = "linux", test))]
use flate2::{Compression, write::ZlibEncoder};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::HashSet,
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::{
        Arc,
        mpsc::{self, Receiver, RecvTimeoutError, Sender},
    },
    thread,
    time::{Duration, Instant},
};
use url::Url;

const LISTS: [&str; 2] = [
    "https://easylist.to/easylist/easylist.txt",
    "https://easylist.to/easylist/easyprivacy.txt",
];
const BODY_MAX: usize = 8 * 1024 * 1024;
const ENGINE_MAX: usize = 128 * 1024 * 1024;
const MAX_RULES_INPUT: usize = 400_000;
const MAX_LINE: usize = 16 * 1024;
const CAP: usize = 40_000;
const MAX_ALLOWLIST: usize = 128;
const CACHE_FILE: &str = "generation-v1.rustle-rules";
const MAGIC: &[u8; 8] = b"RUSTLB01";
// 8-byte length and 32-byte SHA-256 for each of the two texts and engine blob.
const CACHE_HEADER: usize = MAGIC.len() + 3 * (8 + 32);
const CACHE_MAX: usize = CACHE_HEADER + 2 * BODY_MAX + ENGINE_MAX;
const INTERVAL: Duration = Duration::from_secs(24 * 60 * 60);
const TIMEOUT: Duration = Duration::from_secs(25);
#[cfg(any(target_os = "macos", test))]
const MARKER_FILTER: &str = "127.0.0.1##+js(rustle-stage35-marker)";
#[cfg(any(target_os = "macos", test))]
const MARKER_FILTER_V6: &str = "[::1]##+js(rustle-stage35-marker)";
#[cfg(any(target_os = "macos", test))]
const EKITAN_FILTERS: [(&str, &str); 2] = [
    (
        "ekitan.com##+js(set, executeImpressionTicketTracking, noopFunc)",
        "executeImpressionTicketTracking",
    ),
    (
        "ekitan.com##+js(set, initHomesTracking, noopFunc)",
        "initHomesTracking",
    ),
];
type Result<T> = std::result::Result<T, String>;

#[cfg(any(target_os = "macos", target_os = "linux", test))]
pub struct Shard {
    pub id: String,
    pub json: String,
}

pub struct Rules {
    pub generation: String,
    #[cfg(any(target_os = "macos", target_os = "linux", test))]
    pub network: Vec<Shard>,
    #[cfg(any(target_os = "macos", target_os = "linux", test))]
    pub cosmetic: Vec<Shard>,
    #[cfg(any(not(target_os = "linux"), test))]
    engine: Arc<Engine>,
    allowlist: HashSet<String>,
    #[cfg(any(target_os = "macos", test))]
    scriptlet_bundle: String,
}

#[cfg(any(target_os = "macos", test))]
pub struct Candidate {
    pub url: String,
    pub resource_type: String,
}

impl Rules {
    // WebKit owns compiled lists after publication. Keep only the data
    // needed by the estimator and generation/allowlist checks.
    #[cfg(any(target_os = "macos", test))]
    pub fn compiled_snapshot(&self) -> Self {
        Self {
            generation: self.generation.clone(),
            network: Vec::new(),
            cosmetic: Vec::new(),
            engine: self.engine.clone(),
            allowlist: self.allowlist.clone(),
            scriptlet_bundle: self.scriptlet_bundle.clone(),
        }
    }

    pub fn allowlist(&self) -> &HashSet<String> {
        &self.allowlist
    }

    #[cfg(any(target_os = "macos", test))]
    pub fn scriptlet_bundle(&self) -> &str {
        &self.scriptlet_bundle
    }

    // Caller provides the top-level document, not a possibly third-party iframe.
    #[cfg(any(not(target_os = "linux"), test))]
    pub fn matches(
        &self,
        url: &str,
        document_url: &str,
        resource_type: &str,
        method: &str,
    ) -> bool {
        self.document_blocks(document_url)
            && url.len() <= 8_192
            && (url.starts_with("http://") || url.starts_with("https://"))
            && Request::new(url, document_url, resource_type, method)
                .is_ok_and(|request| self.engine.check_network_request(&request).should_block())
    }

    // This is deliberately not a network interception counter. Usually the DOM
    // cannot describe all WebKit-blocked subresources or their actual method.
    #[cfg(any(target_os = "macos", test))]
    pub fn estimate(&self, document_url: &str, candidates: &[Candidate]) -> Vec<(String, String)> {
        if !self.document_blocks(document_url) {
            return Vec::new();
        }
        let mut seen = HashSet::new();
        candidates
            .iter()
            .take(512)
            .filter(|item| {
                !item.resource_type.is_empty()
                    && item.resource_type.len() <= 32
                    && item.url.len() <= 8_192
                    && seen.insert((&item.url, &item.resource_type))
                    && self.matches(&item.url, document_url, &item.resource_type, "GET")
            })
            .filter_map(|item| {
                let url = Url::parse(&item.url).ok()?;
                Some((url.host_str()?.to_owned(), item.resource_type.clone()))
            })
            .collect()
    }

    #[cfg(any(not(target_os = "linux"), test))]
    fn document_blocks(&self, document_url: &str) -> bool {
        document_url.len() <= 8_192
            && Url::parse(document_url).is_ok_and(|url| {
                matches!(url.scheme(), "https" | "http")
                    && url
                        .host_str()
                        .is_some_and(|h| !self.allowlist.contains(h.trim_end_matches('.')))
            })
    }
}

pub enum Source {
    Public,
    // Test-only path selected by local QA, never user/web content or settings.
    Fixture(Url),
}

pub enum WorkerEvent {
    Ready(Arc<Rules>),
    Failed(String),
}

enum Command {
    Refresh,
    Allowlist(HashSet<String>),
}

pub struct Worker {
    commands: Sender<Command>,
}

impl Worker {
    pub fn refresh(&self) {
        let _ = self.commands.send(Command::Refresh);
    }

    pub fn set_allowlist(&self, allow: HashSet<String>) {
        let _ = self.commands.send(Command::Allowlist(allow));
    }
}

pub fn start(
    cache_dir: PathBuf,
    allow: HashSet<String>,
    source: Source,
    emit: impl Fn(WorkerEvent) + Send + 'static,
) -> Worker {
    let (commands, rx) = mpsc::channel();
    // Keep a separate sender for failure reporting even if thread spawn fails.
    let emit = std::sync::Mutex::new(emit);
    let emit = Arc::new(emit);
    let child_emit = emit.clone();
    let spawn = thread::Builder::new()
        .name("rustle-adblock".into())
        .spawn(move || {
            run(&cache_dir, allow, source, rx, |event| {
                if let Ok(emit) = child_emit.lock() {
                    emit(event);
                }
            })
        });
    if let Err(error) = spawn
        && let Ok(emit) = emit.lock()
    {
        emit(WorkerEvent::Failed(format!("adblock worker: {error}")));
    }
    Worker { commands }
}

fn run(
    cache: &Path,
    mut allow: HashSet<String>,
    source: Source,
    rx: Receiver<Command>,
    emit: impl Fn(WorkerEvent),
) {
    let mut current: Option<Prepared> = None;
    if matches!(source, Source::Public) {
        match read_cache(cache)
            .and_then(|cached| cached.map(|raw| Prepared::build(&raw, false)).transpose())
        {
            Ok(previous) => current = previous,
            Err(e) => emit(WorkerEvent::Failed(e)),
        }
    }
    publish(&current, &allow, &emit);

    // The write replay explicitly requests its first refresh after observing
    // pending UI. A cold GTK Shell can start after the fixture's first reply.
    let mut refresh = !matches!(&source, Source::Fixture(url)
        if url.path() == "/lists/one-good-then-fail.txt");
    let mut next = Instant::now() + INTERVAL;
    loop {
        if refresh {
            refresh = false;
            let result = fetch(&source).and_then(|raw| {
                let fixture = matches!(source, Source::Fixture(_));
                let generation = input_id(&raw, fixture);
                if let Some(old) = current.as_ref().filter(|old| old.id == generation) {
                    drop(raw);
                    emit(WorkerEvent::Ready(Arc::new(old.snapshot(&allow)?)));
                    return Ok(());
                }
                let next = Prepared::build(&raw, fixture)?;
                // Ensure there is a usable snapshot before replacing the cache.
                let baked = Arc::new(next.snapshot(&allow)?);
                if !fixture && let Err(e) = write_cache(cache, &raw, &next.engine.serialize()) {
                    emit(WorkerEvent::Failed(e));
                }
                current = Some(next);
                emit(WorkerEvent::Ready(baked));
                Ok(())
            });
            if let Err(error) = result {
                // On HTTP/validation/conversion failure, leave both old Rules and its cache intact.
                emit(WorkerEvent::Failed(error));
            }
            next = Instant::now() + INTERVAL;
        }
        match rx.recv_timeout(next.saturating_duration_since(Instant::now())) {
            Ok(command) => {
                let mut changed = false;
                for command in std::iter::once(command).chain(rx.try_iter().take(128)) {
                    match command {
                        Command::Refresh => refresh = true,
                        Command::Allowlist(updated) if updated != allow => {
                            allow = updated;
                            changed = true;
                        }
                        Command::Allowlist(_) => {}
                    }
                }
                if changed {
                    publish(&current, &allow, &emit);
                }
            }
            Err(RecvTimeoutError::Timeout) => refresh = true,
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }
}

fn publish(current: &Option<Prepared>, allow: &HashSet<String>, emit: &impl Fn(WorkerEvent)) {
    if let Some(prepared) = current.as_ref() {
        emit(match prepared.snapshot(allow) {
            Ok(rules) => WorkerEvent::Ready(Arc::new(rules)),
            Err(error) => WorkerEvent::Failed(error),
        });
    }
}

fn fetch(source: &Source) -> Result<[String; 2]> {
    let agent = ureq::Agent::config_builder()
        .https_only(matches!(source, Source::Public))
        .proxy(None) // Do not derive a destination from environmental proxies.
        .max_redirects(0)
        .timeout_global(Some(TIMEOUT))
        .build()
        .new_agent();
    match source {
        Source::Public => Ok([fetch_one(&agent, LISTS[0])?, fetch_one(&agent, LISTS[1])?]),
        Source::Fixture(url) => {
            if !allowed_fixture(url) {
                return Err("adblock fixture: expected exact loopback URL and fixture path".into());
            }
            Ok([
                fetch_one(&agent, url.as_str())?,
                "[Adblock Plus 2.0]\n".into(),
            ])
        }
    }
}

fn allowed_fixture(url: &Url) -> bool {
    url.scheme() == "http"
        && matches!(url.host_str(), Some("127.0.0.1" | "[::1]"))
        && url.port().is_some()
        && url.username().is_empty()
        && url.password().is_none()
        && url.query().is_none()
        && url.fragment().is_none()
        && matches!(
            url.path(),
            "/lists/fixture.txt" | "/lists/fail.txt" | "/lists/one-good-then-fail.txt"
        )
}

fn fetch_one(agent: &ureq::Agent, endpoint: &str) -> Result<String> {
    let response = agent
        .get(endpoint)
        .header("Accept", "text/plain")
        .header("Accept-Encoding", "identity")
        .header("User-Agent", "Rustle/0.1 list-updater")
        .call()
        .map_err(|e| format!("adblock subscription request failed: {e}"))?;
    if response.status() != 200 {
        return Err(format!(
            "adblock subscription: unexpected status {}",
            response.status()
        ));
    }
    let bytes = read_limit(response.into_body().into_reader(), BODY_MAX)
        .map_err(|e| format!("adblock subscription body: {e}"))?;
    let txt = String::from_utf8(bytes).map_err(|_| "adblock subscription is not UTF-8")?;
    check_list(&txt)?;
    Ok(txt)
}

fn check_list(s: &str) -> Result<()> {
    let Some(header) = s.lines().next() else {
        return Err("adblock subscription is empty".into());
    };
    if !matches!(
        header.trim_end(),
        "[Adblock Plus 2.0]" | "[Adblock Plus 1.1]" | "[Adblock Plus]"
    ) {
        return Err("adblock subscription header is not recognized".into());
    }
    if s.len() > BODY_MAX || s.contains('\0') {
        return Err("adblock subscription exceeds limits or contains NUL".into());
    }
    if s.lines().take(MAX_RULES_INPUT + 1).count() > MAX_RULES_INPUT
        || s.lines().any(|line| line.len() > MAX_LINE)
    {
        return Err("adblock subscription line limits exceeded".into());
    }
    Ok(())
}

fn read_limit(reader: impl Read, max: usize) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    reader.take(max as u64 + 1).read_to_end(&mut bytes)?;
    if bytes.len() > max {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "size limit exceeded",
        ));
    }
    Ok(bytes)
}

// The worker lives for the whole browser session. Store actions compressed
// between allowlist edits. Only serde_json output enters this in-memory stream.
// A trailing comma per action lets us read a whole shard without reparsing.
struct ActionWriter {
    #[cfg(any(target_os = "macos", target_os = "linux", test))]
    stream: io::BufWriter<ZlibEncoder<Vec<u8>>>,
    lengths: Vec<u32>,
}

impl ActionWriter {
    fn new() -> Self {
        Self {
            #[cfg(any(target_os = "macos", target_os = "linux", test))]
            stream: io::BufWriter::new(ZlibEncoder::new(Vec::new(), Compression::fast())),
            lengths: Vec::new(),
        }
    }

    fn push(&mut self, rule: &str) -> Result<()> {
        let len = u32::try_from(rule.len() + 1).map_err(|e| e.to_string())?;
        #[cfg(any(target_os = "macos", target_os = "linux", test))]
        self.stream
            .write_all(rule.as_bytes())
            .and_then(|_| self.stream.write_all(b","))
            .map_err(|e| e.to_string())?;
        self.lengths.push(len);
        Ok(())
    }

    fn finish(self) -> Result<Actions> {
        #[cfg(any(target_os = "macos", target_os = "linux", test))]
        let encoder = self.stream.into_inner().map_err(|e| e.to_string())?;
        Ok(Actions {
            #[cfg(any(target_os = "macos", target_os = "linux", test))]
            bytes: encoder
                .finish()
                .map_err(|e| e.to_string())?
                .into_boxed_slice(),
            lengths: self.lengths.into_boxed_slice(),
        })
    }
}

struct Actions {
    #[cfg(any(target_os = "macos", target_os = "linux", test))]
    bytes: Box<[u8]>,
    lengths: Box<[u32]>,
}

type EncodedRule = Box<str>;

fn encode_rule(rule: &Value) -> Result<EncodedRule> {
    serde_json::to_string(rule)
        .map(String::into_boxed_str)
        .map_err(|e| e.to_string())
}

struct Prepared {
    id: String,
    network: Actions,
    cosmetic: Actions,
    exceptions: Vec<EncodedRule>,
    engine: Arc<Engine>,
    #[cfg(any(target_os = "macos", test))]
    scripts: Vec<(&'static str, &'static str)>,
}

impl Prepared {
    fn build(raw: &[String; 2], fixture: bool) -> Result<Self> {
        if !fixture
            && (raw[0] == raw[1]
                || raw
                    .iter()
                    .any(|list| list.lines().take(1_000).count() < 1_000))
        {
            return Err("adblock subscriptions unexpectedly identical or short".into());
        }
        let mut set = FilterSet::new(true);
        for list in raw {
            check_list(list)?;
            set.add_filter_list(list.clone(), ParseOptions::default());
        }
        let (rules, _) = set
            .into_content_blocking()
            .map_err(|()| "adblock Safari conversion requires debug parser")?;
        let (mut network, mut cosmetic, mut exceptions) =
            (ActionWriter::new(), ActionWriter::new(), vec![]);
        for rule in rules {
            let kind = rule.action.typ.clone();
            let mut item = serde_json::to_value(rule).map_err(|e| e.to_string())?;
            if let Some(trigger) = item["trigger"].as_object_mut() {
                for value in trigger.values_mut() {
                    if let Some(array) = value.as_array_mut() {
                        array.sort_by_cached_key(Value::to_string);
                    }
                }
            }
            let item = encode_rule(&item)?;
            match kind {
                CbType::CssDisplayNone => cosmetic.push(&item)?,
                CbType::IgnorePreviousRules => exceptions.push(item),
                _ => network.push(&item)?,
            };
        }
        let network = network.finish()?;
        let cosmetic = cosmetic.finish()?;
        if !fixture && network.lengths.is_empty() {
            return Err("adblock conversion produced no network rules".into());
        }
        #[cfg(any(target_os = "macos", test))]
        let scripts = selected_scripts(raw, fixture);
        // Keep the engine non-debug so serialized data doesn't duplicate all original lines.
        let mut production = FilterSet::new(false);
        for list in raw {
            production.add_filter_list(list.clone(), ParseOptions::default());
        }
        Ok(Self {
            id: input_id(raw, fixture),
            network,
            cosmetic,
            exceptions,
            engine: Arc::new(Engine::new_with_filter_set(production)),
            #[cfg(any(target_os = "macos", test))]
            scripts,
        })
    }

    fn snapshot(&self, allowlist: &HashSet<String>) -> Result<Rules> {
        let hosts = sorted_hosts(allowlist)?;
        let mut exceptions = self.exceptions.clone();
        if !hosts.is_empty() {
            let urls: Vec<_> = hosts.iter().map(|h| host_pattern(h)).collect();
            // WK exceptions are scoped to their own list, so every shard ends with this rule.
            exceptions.push(encode_rule(&json!({
                "trigger": {"url-filter": ".*", "if-top-url": urls},
                "action": {"type": "ignore-previous-rules"}
            }))?);
        }
        // Preserve the same last-good generation checks on WebView2, without
        // publishing WebKit JSON or scriptlets that only WKWebView consumes.
        #[cfg(not(any(target_os = "macos", target_os = "linux", test)))]
        if !self.network.lengths.is_empty() || !self.cosmetic.lengths.is_empty() {
            shard_size(CAP, exceptions.len())?;
        }
        let mut id = Sha256::new();
        id.update(self.id.as_bytes());
        for host in hosts {
            id.update([0]);
            id.update(host.as_bytes());
        }
        let generation = hex(&id.finalize());
        Ok(Rules {
            generation,
            #[cfg(any(target_os = "macos", target_os = "linux", test))]
            network: shard("network", &self.network, &exceptions, CAP)?,
            #[cfg(any(target_os = "macos", target_os = "linux", test))]
            cosmetic: shard("cosmetic", &self.cosmetic, &exceptions, CAP)?,
            #[cfg(any(not(target_os = "linux"), test))]
            engine: self.engine.clone(),
            allowlist: allowlist.clone(),
            #[cfg(any(target_os = "macos", test))]
            scriptlet_bundle: scriptlet_bootstrap(&self.scripts, allowlist),
        })
    }
}

fn sorted_hosts(allow: &HashSet<String>) -> Result<Vec<&str>> {
    if allow.len() > MAX_ALLOWLIST {
        return Err("adblock allowlist exceeds 128 hosts".into());
    }
    let mut hosts: Vec<_> = allow.iter().map(String::as_str).collect();
    if hosts.iter().any(|h| {
        h.len() > 253
            || !h
                .bytes()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || b".-[]:".contains(&c))
            || !Url::parse(&format!("https://{h}/")).is_ok_and(|url| url.host_str() == Some(*h))
    }) {
        return Err("adblock allowlist must contain exact canonical hostnames".into());
    }
    hosts.sort_unstable();
    Ok(hosts)
}

fn host_pattern(host: &str) -> String {
    let trailing = if host.starts_with('[') { "" } else { r"(\.)?" };

    let host = host
        .replace('.', "\\.")
        .replace('[', "\\[")
        .replace(']', "\\]");
    format!(r"^https?://([^/?#@]*@)?{host}{trailing}(:[0-9]+)?/")
}

fn shard_size(cap: usize, exceptions: usize) -> Result<usize> {
    cap.checked_sub(exceptions)
        .filter(|n| *n > 0)
        .ok_or_else(|| "adblock: exceptions exceed the WK shard rule budget".into())
}

#[cfg(any(target_os = "macos", target_os = "linux", test))]
fn shard(
    kind: &str,
    actions: &Actions,
    exceptions: &[EncodedRule],
    cap: usize,
) -> Result<Vec<Shard>> {
    if actions.lengths.is_empty() {
        return Ok(vec![]);
    }
    let size = shard_size(cap, exceptions.len())?;
    let mut stream = flate2::read::ZlibDecoder::new(&*actions.bytes);
    let suffix = exceptions.iter().map(|r| r.len() + 1).sum::<usize>();
    let shards = actions
        .lengths
        .chunks(size)
        .map(|part| {
            let bytes = part.iter().map(|&n| n as usize).sum::<usize>();
            let mut buf = Vec::with_capacity(1 + bytes + suffix);
            buf.push(b'[');
            buf.resize(1 + bytes, 0);
            stream
                .read_exact(&mut buf[1..])
                .map_err(|e| e.to_string())?;
            for rule in exceptions {
                buf.extend_from_slice(rule.as_bytes());
                buf.push(b',');
            }
            if buf.pop() != Some(b',') {
                return Err("invalid rule boundary".into());
            }
            buf.push(b']');
            let json = String::from_utf8(buf).map_err(|e| e.to_string())?;
            let id = format!("rustle-stage35-v1-{kind}-{}", hash(json.as_bytes()));
            Ok(Shard { id, json })
        })
        .collect::<Result<Vec<_>>>()?;
    if stream.read(&mut [0]).map_err(|e| e.to_string())? != 0 {
        return Err("unexpected trailing rules".into());
    }
    Ok(shards)
}

#[cfg(any(target_os = "macos", test))]
fn selected_scripts(raw: &[String; 2], fixture: bool) -> Vec<(&'static str, &'static str)> {
    // Only two exact filters can be used in either mode. Scan all lines for
    // exceptions, even after both matches, without indexing entire lists.
    let filters = if fixture {
        [(MARKER_FILTER, "127.0.0.1"), (MARKER_FILTER_V6, "[::1]")]
    } else {
        EKITAN_FILTERS
    };
    let mut found = [false; 2];
    for line in raw.iter().flat_map(|list| list.lines().map(str::trim)) {
        if line.contains("#@#+js(")
            && (line.contains("noopFunc")
                || line.contains("#@#+js()")
                || line.contains("rustle-stage35-marker"))
        {
            return vec![];
        }
        for (hit, (exact, _)) in found.iter_mut().zip(filters) {
            *hit |= line == exact;
        }
    }
    filters
        .into_iter()
        .zip(found)
        .filter(|(_, hit)| *hit)
        .map(|((_, value), _)| {
            if fixture {
                (value, "rustleStage35DocStart")
            } else {
                ("ekitan.com", value)
            }
        })
        .collect()
}

#[cfg(any(target_os = "macos", test))]
fn scriptlet_bootstrap(
    scripts: &[(&'static str, &'static str)],
    allow: &HashSet<String>,
) -> String {
    let cmds = scripts
        .iter()
        .copied()
        .filter(|(h, _)| !allow.contains(*h))
        .collect::<Vec<_>>();
    if cmds.is_empty() {
        return String::new();
    }
    // All strings are hardcoded application constants, NOT ABP argument substitutions.
    let cmds = json!(cmds);
    format!(
        r#"(()=>{{if(window.top!==window || !/^https?:$/.test(location.protocol))return;
            for(const [host,property] of {cmds}){{
              if(host!==location.hostname.replace(/\.$/,''))continue;
              if(property==='rustleStage35DocStart') {{ window.rustleStage35DocStart=true; continue; }}
              try {{ Object.defineProperty(window, property, {{value:()=>undefined,configurable:false}}); }} catch(_){{}}
            }}
        }})();"#
    )
}

fn input_id(raw: &[String; 2], fixture: bool) -> String {
    let mut digest = Sha256::new();
    digest.update(if fixture {
        b"fixture-v1"
    } else {
        b"easylistv1"
    });
    for body in raw {
        digest.update((body.len() as u64).to_le_bytes());
        digest.update(body.as_bytes());
    }
    hex(&digest.finalize())
}

#[cfg(any(target_os = "macos", target_os = "linux", test))]
fn hash(bytes: &[u8]) -> String {
    hex(&Sha256::digest(bytes))
}

fn hex(bytes: &[u8]) -> String {
    const NIBBLE: &[u8; 16] = b"0123456789abcdef";
    let mut text = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        text.push(NIBBLE[(b >> 4) as usize] as char);
        text.push(NIBBLE[(b & 15) as usize] as char);
    }
    text
}

fn read_cache(dir: &Path) -> Result<Option<[String; 2]>> {
    match crate::storage::check_directory(dir, false) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err("adblock cache is not a real application-state directory".into()),
    }
    let path = dir.join(CACHE_FILE);
    match fs::symlink_metadata(&path) {
        Ok(meta) if !meta.is_file() || meta.len() > CACHE_MAX as u64 => {
            return Err("adblock cache: not a regular bounded file".into());
        }
        Ok(_) => (),
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("adblock cache: {e}")),
    }
    let bytes = read_limit(
        File::open(path).map_err(|e| format!("adblock cache: {e}"))?,
        CACHE_MAX,
    )
    .map_err(|e| format!("adblock cache read: {e}"))?;
    decode_cache(&bytes).map(Some)
}

fn decode_cache(bytes: &[u8]) -> Result<[String; 2]> {
    if bytes.len() < CACHE_HEADER || &bytes[..MAGIC.len()] != MAGIC {
        return Err("adblock cache header invalid".into());
    }
    let mut offset = CACHE_HEADER;
    let mut texts = Vec::with_capacity(2);
    for (i, limit) in [BODY_MAX, BODY_MAX, ENGINE_MAX].into_iter().enumerate() {
        let h = MAGIC.len() + i * 40;
        let len = u64::from_le_bytes(bytes[h..h + 8].try_into().expect("checked header"));
        if len == 0 || len > limit as u64 {
            return Err("adblock cache section size invalid".into());
        }
        let end = offset + len as usize;
        let Some(body) = bytes.get(offset..end) else {
            return Err("adblock cache is truncated".into());
        };
        if Sha256::digest(body).as_slice() != &bytes[h + 8..h + 40] {
            return Err("adblock cache digest mismatch".into());
        }
        if i < 2 {
            let text = std::str::from_utf8(body).map_err(|_| "adblock cached list is not UTF-8")?;
            check_list(text)?;
            texts.push(text.to_owned());
        }
        // Blob is bounded and hashed, but deliberately never deserialized.
        offset = end;
    }
    if bytes.len() != offset {
        return Err("adblock cache contains unexpected trailing data".into());
    }
    texts
        .try_into()
        .map_err(|_| "adblock cache sequence invalid".into())
}

fn write_cache(dir: &Path, raw: &[String; 2], engine: &[u8]) -> Result<()> {
    if engine.is_empty() || engine.len() > ENGINE_MAX {
        return Err("adblock engine cache exceeds size bound".into());
    }
    crate::storage::check_directory(dir, true)
        .map_err(|_| "adblock cache is not a real application-state directory".to_owned())?;
    let name = format!(".generation-{}-new", std::process::id());
    let temp = dir.join(name);
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options
        .open(&temp)
        .map_err(|e| format!("adblock cache temp: {e}"))?;
    let result = (|| -> io::Result<()> {
        encode_cache(&mut file, [raw[0].as_bytes(), raw[1].as_bytes(), engine])?;
        file.sync_all()?;
        drop(file);
        fs::rename(&temp, dir.join(CACHE_FILE))?;
        #[cfg(unix)]
        if let Ok(parent) = File::open(dir) {
            let _ = parent.sync_all();
        }
        Ok(())
    })();
    if let Err(e) = result {
        let _ = fs::remove_file(temp);
        return Err(format!("adblock cache replace: {e}"));
    }
    Ok(())
}

fn encode_cache(mut output: impl Write, sections: [&[u8]; 3]) -> io::Result<()> {
    output.write_all(MAGIC)?;
    for bytes in sections {
        output.write_all(&(bytes.len() as u64).to_le_bytes())?;
        output.write_all(&Sha256::digest(bytes))?;
    }
    for bytes in sections {
        output.write_all(bytes)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> [String; 2] {
        [
            format!("[Adblock Plus 2.0]\n/rustle-blocked.js$script\n##.ADBAR\n{MARKER_FILTER}\n"),
            "[Adblock Plus 1.1]\n".into(),
        ]
    }

    #[test]
    fn fixture_source_allows_only_named_loopback() {
        for good in [
            "http://127.0.0.1:1234/lists/fixture.txt",
            "http://[::1]:3256/lists/fail.txt",
            "http://127.0.0.1:1234/lists/one-good-then-fail.txt",
        ] {
            assert!(allowed_fixture(&Url::parse(good).unwrap()));
        }
        for bad in [
            "https://127.0.0.1:1234/lists/fixture.txt",
            "http://127.0.0.1/lists/fixture.txt",
            "http://localhost:1234/lists/fixture.txt",
            "http://localhost.example:1234/lists/fixture.txt",
            "http://a@127.0.0.1:1234/lists/fixture.txt",
            "http://127.0.0.1:1234/lists/fixture.txt?q=bad",
            "http://127.0.0.1:1234/not-fixture",
        ] {
            assert!(!allowed_fixture(&Url::parse(bad).unwrap()));
        }
    }

    #[test]
    fn compiled_snapshot_drops_json_but_shares_the_matching_engine() {
        let prepared = Prepared::build(&fixture(), true).unwrap();
        for allow in [HashSet::new(), HashSet::from(["127.0.0.1".into()])] {
            let raw = prepared.snapshot(&allow).unwrap();
            let compiled = raw.compiled_snapshot();
            assert!(!raw.network.is_empty() && !raw.cosmetic.is_empty());
            assert!(compiled.network.is_empty() && compiled.cosmetic.is_empty());
            assert!(Arc::ptr_eq(&raw.engine, &compiled.engine));
            assert_eq!(compiled.generation, raw.generation);
            assert_eq!(compiled.allowlist(), &allow);
            assert_eq!(compiled.scriptlet_bundle(), raw.scriptlet_bundle());
        }
    }

    #[test]
    fn whitelist_changes_generation_and_comes_last_in_all_shards() {
        let prepared = Prepared::build(&fixture(), true).unwrap();
        let base = prepared.snapshot(&HashSet::new()).unwrap();
        let enabled = prepared
            .snapshot(&HashSet::from(["127.0.0.1".into()]))
            .unwrap();
        assert_ne!(base.generation, enabled.generation);
        for list in [&enabled.network, &enabled.cosmetic] {
            assert!(!list.is_empty());
            for item in list {
                let rules: Vec<Value> = serde_json::from_str(&item.json).unwrap();
                let last = rules.last().unwrap();
                assert_eq!(last["action"]["type"], "ignore-previous-rules");
                assert_eq!(
                    last["trigger"]["if-top-url"][0],
                    r"^https?://([^/?#@]*@)?127\.0\.0\.1(\.)?(:[0-9]+)?/"
                );
            }
        }
        assert!(!base.scriptlet_bundle().is_empty());
        assert!(enabled.scriptlet_bundle().is_empty());
    }

    #[test]
    fn matches_and_estimate_are_scoped_to_document_host() {
        let prepared = Prepared::build(&fixture(), true).unwrap();
        let base = prepared
            .snapshot(&HashSet::from(["127.0.0.1".into()]))
            .unwrap();
        let a = "http://localhost:1234/rustle-blocked.js";
        assert!(base.matches(a, "http://localhost:1234/", "script", "GET"));
        assert!(!base.matches(a, "http://127.0.0.1:1234/", "script", "GET"));
        assert!(!base.matches(a, "file:///private/a", "script", "GET"));
        let candidates: Vec<_> = (0..3)
            .map(|_| Candidate {
                url: a.into(),
                resource_type: "script".into(),
            })
            .collect();
        assert_eq!(
            base.estimate("http://localhost:1234/", &candidates),
            vec![("localhost".to_owned(), "script".to_owned())]
        );
    }

    #[test]
    fn cache_corruption_cannot_be_silently_accepted() {
        let [a, b] = fixture();
        let prepared = Prepared::build(&[a.clone(), b.clone()], true).unwrap();
        let engine = prepared.engine.serialize();
        let mut bytes = Vec::new();
        encode_cache(&mut bytes, [a.as_bytes(), b.as_bytes(), &engine]).unwrap();
        assert_eq!(decode_cache(&bytes).unwrap(), [a, b]);
        let tail = bytes.len() - 1;
        bytes[tail] ^= 1;
        assert!(decode_cache(&bytes).is_err());
        assert!(decode_cache(&bytes[..tail]).is_err());
    }

    fn pack(values: &[Value]) -> Actions {
        let mut writer = ActionWriter::new();
        for v in values {
            writer.push(&encode_rule(v).unwrap()).unwrap();
        }
        writer.finish().unwrap()
    }

    #[test]
    fn packed_rules_round_trip_across_large_shard_boundaries() {
        let mut writer = ActionWriter::new();
        let mut bytes = 0;
        for i in 0..=CAP {
            let value = json!({"trigger":{"url-filter":format!("example{i}\\.test")}, "action":{"type":"block"}});
            let text = encode_rule(&value).unwrap();
            bytes += text.len();
            writer.push(&text).unwrap();
        }
        let mut actions = writer.finish().unwrap();
        let packed = actions.bytes.len() + std::mem::size_of_val(&*actions.lengths);
        assert!(packed < bytes / 2);
        eprintln!("test JSON bytes={bytes} packed with index={packed}");
        for extra in [vec![], vec![encode_rule(&json!("allow")).unwrap()]] {
            let lists = shard("network", &actions, &extra, CAP).unwrap();
            assert_eq!(lists.len(), 2);
            let mut index = 0;
            for list in lists {
                let mut rules: Vec<Value> = serde_json::from_str(&list.json).unwrap();
                assert!(rules.len() <= CAP);
                if !extra.is_empty() {
                    assert_eq!(rules.pop(), Some(json!("allow")));
                }
                for rule in rules {
                    assert_eq!(
                        rule["trigger"]["url-filter"],
                        format!("example{index}\\.test")
                    );
                    index += 1;
                }
            }
            assert_eq!(index, CAP + 1);
        }
        actions.bytes[0] ^= 1;
        assert!(shard("network", &actions, &[], CAP).is_err());
    }

    #[test]
    fn every_shard_repeats_exceptions_within_cap() {
        let actions = pack(&[json!(1), json!(2), json!(3)]);
        let exceptions = [encode_rule(&json!("except")).unwrap()];
        let partitions = shard("network", &actions, &exceptions, 3).unwrap();
        assert_eq!(partitions.len(), 2);
        assert_eq!(partitions[0].json, r#"[1,2,"except"]"#);
        assert_eq!(partitions[1].json, r#"[3,"except"]"#);
        assert!(shard("network", &actions, &exceptions, 1).is_err());
    }

    #[test]
    fn compact_shards_preserve_json_bytes_and_cache_identity() {
        let actions = [
            json!({"trigger":{"url-filter":r#"a\b"],["#},"action":{"type":"block"}}),
            json!({"selector":"тест\n#banner"}),
            json!({"args":[1,true,null]}),
        ];
        let ignored = json!({"action":{"type":"ignore-previous-rules"}});
        let encoded = pack(&actions);
        let exceptions = [encode_rule(&ignored).unwrap()];
        for extra in [&exceptions[..], &[][..]] {
            let shards = shard("network", &encoded, extra, 3).unwrap();
            let chunks = actions.chunks(3 - extra.len());
            assert_eq!(chunks.len(), shards.len());
            for (chunk, actual) in chunks.zip(shards) {
                let mut old = chunk.to_vec();
                if !extra.is_empty() {
                    old.push(ignored.clone());
                }
                let expected = serde_json::to_string(&old).unwrap();
                assert_eq!(actual.json, expected);
                assert_eq!(
                    actual.id,
                    format!("rustle-stage35-v1-network-{}", hash(expected.as_bytes()))
                );
            }
        }
    }

    #[test]
    fn scriptlet_scan_preserves_order_deduplicates_and_honors_late_exceptions() {
        let [(first, a), (second, b)] = EKITAN_FILTERS;
        let mut lists = [format!("{second}\n{second}"), format!("  {first}  \n")];
        assert_eq!(
            selected_scripts(&lists, false),
            vec![("ekitan.com", a), ("ekitan.com", b)]
        );
        lists[1].push_str("other.test#@#+js()");
        assert!(selected_scripts(&lists, false).is_empty());
    }

    #[test]
    fn scriptlet_resource_is_fixed_and_supports_no_remote_code() {
        let mut source = fixture();
        source[0].push_str("127.0.0.1##+js(rustle-stage35-marker, alert(1))\n");
        let prepared = Prepared::build(&source, true).unwrap();
        assert!(
            !prepared
                .snapshot(&HashSet::new())
                .unwrap()
                .scriptlet_bundle()
                .contains("alert(1)")
        );
        assert_eq!(selected_scripts(&source, false), vec![]);
        let mut production = fixture();
        production[1].push_str(EKITAN_FILTERS[0].0);
        assert_eq!(
            selected_scripts(&production, false),
            vec![("ekitan.com", "executeImpressionTicketTracking")]
        );
    }
}
