use super::*;
#[derive(Default)]
pub(super) struct State {
    pending: usize,
    latest: Option<(ViewKey, u64)>,
    retry: bool,
    agent: std::sync::OnceLock<ureq::Agent>,
}

fn request(route: &str) -> Option<(u64, String)> {
    let (serial, query) = route.strip_prefix("rustle:suggest/")?.split_once('?')?;
    let mut pairs = url::form_urlencoded::parse(query.as_bytes());
    let (key, text) = pairs.next()?;
    let text = text.trim();
    // Only short search phrases. Never forward addresses, paths or pasted tokens.
    if key != "q"
        || pairs.next().is_some()
        || !(2..=96).contains(&text.chars().count())
        || !text
            .chars()
            .all(|c| c.is_alphanumeric() || " -'".contains(c))
        || text
            .split_whitespace()
            .any(|part| part.len() > 32 && part.is_ascii())
        || !text.chars().any(char::is_alphabetic)
        || text.to_ascii_lowercase().starts_with("localhost")
    {
        return None;
    }
    Some((serial.parse().ok()?, text.to_owned()))
}

fn agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .https_only(true)
        .max_redirects(0)
        .timeout_global(Some(Duration::from_secs(6)))
        .build()
        .new_agent()
}
fn fetch(client: &ureq::Agent, engine: SearchEngine, query: &str) -> AppResult<Vec<String>> {
    let mut url = Url::parse(match engine {
        SearchEngine::Google => {
            "https://suggestqueries.google.com/complete/search?client=firefox&ie=utf-8&oe=utf-8"
        }
        SearchEngine::DuckDuckGo => "https://duckduckgo.com/ac/?type=list",
    })?;
    url.query_pairs_mut().append_pair("q", query);
    let mut result = client.get(url.as_str()).call()?;
    let data = result.body_mut().with_config().limit(32768).read_to_vec()?;
    let reply: Value = serde_json::from_slice(&data)?;
    Ok(reply[1]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .filter(|s| !s.is_empty() && s.len() <= 384 && !s.contains(char::is_control))
        .take(6)
        .map(str::to_owned)
        .collect())
}

impl App {
    fn can_suggest(&self, key: ViewKey) -> bool {
        !self.memory
            && !self.in_private()
            && !self.appearance
            && key.id == self.active
            && self.key_index(key).is_some()
            && self.tabs[self.current()].url() == ABOUT
            && self.tabs[self.current()]
                .view
                .as_ref()
                .is_some_and(|v| v.local_start())
    }
    pub(super) fn suggest(&mut self, key: ViewKey, route: &str) {
        if !self.can_suggest(key) || !palette_window_active(&self.window) {
            return;
        }
        let Some((serial, text)) = request(route) else {
            return;
        };
        self.suggestions.latest = Some((key, serial));
        self.suggestions.retry = self.suggestions.pending >= 2;
        if self.suggestions.retry {
            return;
        }
        self.suggestions.pending += 1;
        let client = self.suggestions.agent.get_or_init(agent).clone();
        let proxy = self.proxy.clone();
        let engine =
            SearchEngine::from_name(&self.config.start_page.search_engine).unwrap_or_default();
        std::thread::spawn(move || {
            let rows = fetch(&client, engine, &text).unwrap_or_default();
            let _ = proxy.send_event(Message::Suggestions(key, serial, rows));
        });
    }
    pub(super) fn show_suggestions(
        &mut self,
        key: ViewKey,
        serial: u64,
        rows: &[String],
    ) -> AppResult<()> {
        self.suggestions.pending = self.suggestions.pending.saturating_sub(1);
        let Some((target, latest)) = self.suggestions.latest else {
            return Ok(());
        };
        if !self.can_suggest(target) {
            return Ok(());
        }
        // Ask the start page to recheck its current input, never queue stale text.
        if std::mem::take(&mut self.suggestions.retry) {
            self.content()
                .evaluate_script(&format!("window.rustleStartPage?.retry?.({latest})"))?;
        } else if key == target && serial == latest && !rows.is_empty() {
            self.content().evaluate_script(&format!(
                "window.rustleStartPage?.suggestions?.({serial},{})",
                serde_json::to_string(rows)?
            ))?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn phrases_only() {
        assert_eq!(
            request("rustle:suggest/5?q=как+дела"),
            Some((5, "как дела".into()))
        );
        for q in [
            "https%3A%2F%2Fexample.org",
            "a%40b",
            "abc.com",
            "file/path",
            "123456",
            "localhost",
            "a",
            "a&q=b",
            "x%0Ay",
        ] {
            assert!(request(&format!("rustle:suggest/5?q={q}")).is_none());
        }
    }
    #[test]
    #[ignore = "contacts both suggestion providers with a fixed public phrase"]
    fn providers() {
        let client = agent();
        for engine in [SearchEngine::Google, SearchEngine::DuckDuckGo] {
            assert!(
                !fetch(&client, engine, "rust programming")
                    .unwrap()
                    .is_empty()
            );
        }
    }
}
