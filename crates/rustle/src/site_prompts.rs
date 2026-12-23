//! Native prompts only. No page gets command IPC or an automatic app launch.
use super::*;
use objc2::MainThreadMarker;
use objc2_app_kit::{NSAlert, NSWorkspace};
use objc2_foundation::{NSString, NSURL};

#[derive(Default)]
pub(super) struct Prompts {
    telegram: Option<(ViewKey, u64)>,
    last_prompt: Option<Instant>,
    youtube: Option<(ViewKey, u64)>,
}

fn confirm(title: &str, detail: &str, action: &str) -> bool {
    let Some(m) = MainThreadMarker::new() else {
        return false;
    };
    let alert = NSAlert::new(m);
    alert.setMessageText(&NSString::from_str(title));
    alert.setInformativeText(&NSString::from_str(detail));
    alert.addButtonWithTitle(&NSString::from_str("Отмена"));
    alert.addButtonWithTitle(&NSString::from_str(action));
    alert.runModal() == 1001
}

fn mail_link(raw: &str) -> Option<Url> {
    let address = raw.strip_prefix("mailto:")?;
    let (local, host) = address.split_once('@')?;
    if address.len() > 254
        || local.is_empty()
        || host.is_empty()
        || !local
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._+-".contains(&b))
        || !host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b".-".contains(&b))
    {
        return None;
    }
    Url::parse(raw).ok()
}
#[test]
fn mail_rejects_extra_headers_and_multiple_addresses() {
    assert!(mail_link("mailto:qa@example.org").is_some());
    for s in [
        "mailto:qa@example.org?bcc=bad",
        "mailto:qa%0a@example.org",
        "mailto:a@foo,b@bar",
    ] {
        assert!(mail_link(s).is_none());
    }
}
// Rebuild only public user/channel links, post links, and invite links.
// Never pass through arbitrary tg commands, extra parameters or credentials.
fn telegram_link(raw: &str) -> Option<Url> {
    if raw.len() > 1024 {
        return None;
    }
    let u = Url::parse(raw).ok()?;
    if !u.username().is_empty()
        || u.password().is_some()
        || u.port().is_some()
        || u.fragment().is_some()
    {
        return None;
    }
    let (invite, name, post) = match (u.scheme(), u.host_str()?) {
        ("https", "t.me" | "telegram.me" | "www.t.me") => {
            if u.query().is_some() {
                return None;
            }
            let mut parts = u.path().trim_start_matches('/').split('/');
            let first = parts.next()?;
            let second = parts.next().filter(|p| !p.is_empty());
            if parts.next().is_some() {
                return None;
            }
            if first == "joinchat" {
                (true, second?.to_owned(), None)
            } else if let Some(code) = first.strip_prefix('+') {
                if second.is_some() {
                    return None;
                }
                (true, code.to_owned(), None)
            } else {
                (false, first.to_owned(), second.map(str::to_owned))
            }
        }
        ("tg", kind @ ("resolve" | "join")) if matches!(u.path(), "" | "/") => {
            let invite = kind == "join";
            let mut name = None;
            let mut post = None;
            for (k, v) in u.query_pairs() {
                match k.as_ref() {
                    "invite" if invite && name.is_none() => name = Some(v.into_owned()),
                    "domain" if !invite && name.is_none() => name = Some(v.into_owned()),
                    "post" if !invite && post.is_none() => post = Some(v.into_owned()),
                    _ => return None,
                }
            }
            (invite, name?, post)
        }
        _ => return None,
    };
    if name.is_empty()
        || name.len() > 128
        || !name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || (invite && b == b'-'))
    {
        return None;
    }
    if !invite
        && (!name.as_bytes()[0].is_ascii_alphabetic()
            || name.len() > 32
            || matches!(
                name.to_ascii_lowercase().as_str(),
                "share"
                    | "login"
                    | "proxy"
                    | "socks"
                    | "addstickers"
                    | "invoice"
                    | "joinchat"
                    | "iv"
                    | "s"
                    | "c"
                    | "boost"
                    | "giftcode"
                    | "confirmphone"
                    | "addlist"
            ))
    {
        return None;
    }
    let mut target = Url::parse(if invite { "tg://join" } else { "tg://resolve" }).ok()?;
    target
        .query_pairs_mut()
        .append_pair(if invite { "invite" } else { "domain" }, &name);
    if let Some(post) = post {
        if !post.bytes().all(|b| b.is_ascii_digit()) || post.parse::<u32>().ok()? == 0 {
            return None;
        }
        target.query_pairs_mut().append_pair("post", &post);
    }
    Some(target)
}

impl App {
    fn prompt_allowed(&self, key: ViewKey) -> bool {
        key.id == self.active
            && self.key_index(key).is_some()
            && !self.memory
            && !self.in_private()
            && !self.appearance
            && !self.content().boundary.borrow().active()
            && palette_window_active(&self.window)
    }
    pub(super) fn offer_app(&mut self, key: ViewKey, raw: &str) -> AppResult<()> {
        if !self.prompt_allowed(key) {
            return Ok(());
        }
        let source = self.content().url()?;
        if !backend::is_network(&source)
            || (!raw.starts_with("tg:") && !raw.starts_with("mailto:") && source != raw)
        {
            return Ok(());
        }
        let Some(target) = mail_link(raw).or_else(|| telegram_link(raw)) else {
            return Ok(());
        };
        let doc = (key, self.tabs[self.current()].navigation);
        if self.prompts.telegram == Some(doc)
            || self
                .prompts
                .last_prompt
                .is_some_and(|t| t.elapsed() < Duration::from_secs(3))
        {
            return Ok(());
        }
        let Some(link) = NSURL::URLWithString(&NSString::from_str(target.as_str())) else {
            return Ok(());
        };
        let ws = NSWorkspace::sharedWorkspace();
        let Some(app) = ws.URLForApplicationToOpenURL(&link) else {
            return Ok(());
        };
        let Some(name) = app.lastPathComponent() else {
            return Ok(());
        };
        self.prompts.telegram = Some(doc);
        self.prompts.last_prompt = Some(Instant::now());
        let mail = target.scheme() == "mailto";
        let destination = if mail {
            target.path().to_string()
        } else if target.host_str() == Some("join") {
            "приглашение в чат".to_string()
        } else {
            format!("@{}", target.query_pairs().next().unwrap().1)
        };
        let site = host(&source).unwrap_or_default();
        if confirm(
            if mail {
                "Открыть почтовое приложение?"
            } else {
                "Открыть ссылку Telegram?"
            },
            &format!(
                "{site} предлагает открыть {destination} в приложении {}.",
                clip_title(&name.to_string())
            ),
            "Открыть",
        ) && self.content().url()? == source
            && ws.URLForApplicationToOpenURL(&link).as_ref() == Some(&app)
            && !ws.openURL(&link)
        {
            self.status("Не удалось открыть приложение")?;
        }
        Ok(())
    }

    pub(super) fn offer_youtube(&mut self, key: ViewKey) -> AppResult<()> {
        if !self.prompt_allowed(key) {
            return Ok(());
        }
        let tab = &self.tabs[self.current()];
        let doc = (key, tab.navigation);
        let source = tab.url().to_owned();
        let Some(site) = host(&source) else {
            return Ok(());
        };
        if self.prompts.youtube == Some(doc)
            || !source.starts_with("https://")
            || !crate::blocker::YOUTUBE_HOSTS.contains(&site.as_str())
            || self.blocker.borrow().excluded(&site)
            || self.content().url()? != source
        {
            return Ok(());
        }
        self.prompts.youtube = Some(doc);
        if confirm(
            "YouTube остановил воспроизведение",
            &format!(
                "Разрешить рекламу на {site}? Rustle сохранит исключение для этого сайта, отключит на нём блокировщик и перезагрузит страницу."
            ),
            "Разрешить и перезагрузить",
        ) && self.content().url()? == source
            && self.tabs[self.current()].key() == key
        {
            self.set_adblock_site(&json!({"host":site,"disabled":true}))?;
        }
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn telegram_targets_are_rebuilt() {
        for (input, expected) in [
            (
                "https://t.me/telegram/15",
                "tg://resolve?domain=telegram&post=15",
            ),
            ("https://t.me/+a-B", "tg://join?invite=a-B"),
            ("tg://resolve?domain=rustle", "tg://resolve?domain=rustle"),
        ] {
            assert_eq!(telegram_link(input).unwrap().as_str(), expected);
        }
        for bad in [
            "https://t.me.attacker.test/name",
            "https://t.me@evil.test/foo",
            "tg://proxy?server=x",
            "tg://resolve?domain=foo&start=evil",
            "tg://join?invite=x%26y",
            "https://t.me/login/123",
            "https://t.me/abc/xyz",
            "https://t.me/share/url?url=x",
            "tg://resolve?domain=foo&domain=bar",
        ] {
            assert!(telegram_link(bad).is_none(), "{bad}");
        }
    }
}
