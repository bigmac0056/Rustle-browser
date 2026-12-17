//! Reviewed actions on the native content child, never on the shell or page JS world.
use serde_json::{Value, json};

const MAX_TARGETS: u16 = 32;
const NOT_SUPPORTED: &str = "Изолированные действия с вкладкой недоступны на этой платформе.";

pub enum Operation {
    Click,
    Fill(String),
    /// Return the currently verified local link. This never changes the page.
    Navigate,
}

pub enum ViewCommand {
    Snapshot {
        generation: String,
    },
    Validate {
        generation: String,
    },
    Highlight {
        generation: String,
        id: u16,
    },
    Verify {
        generation: String,
        id: u16,
    },
    Apply {
        generation: String,
        id: u16,
        operation: Operation,
    },
    Clear,
}

fn generation_token(token: &str) -> Result<&str, String> {
    if (1..=80).contains(&token.len())
        && token
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    {
        Ok(token)
    } else {
        Err("Недопустимая ревизия снимка страницы.".into())
    }
}

fn target_id(id: u16) -> Result<u16, String> {
    (1..=MAX_TARGETS)
        .contains(&id)
        .then_some(id)
        .ok_or_else(|| "Недопустимый номер элемента страницы.".into())
}

fn plain_text(text: &str) -> bool {
    !text.trim().is_empty()
        && text.len() <= 768
        && text.chars().count() <= 192
        && text.chars().all(|c| {
            c.is_alphabetic()
                || c.is_ascii_digit()
                || matches!(c, ' ' | '.' | ',' | '-' | '_' | '?' | '!' | '\'' | '’')
        })
        && !text.as_bytes().windows(2).any(|w| w == b"..")
        && !text.split(' ').any(|word| {
            let lower = word.to_ascii_lowercase();
            lower.starts_with("sk-")
                || lower.starts_with("akia")
                || lower.starts_with("ghp_")
                || lower == "bearer"
                || lower
                    .as_bytes()
                    .iter()
                    .filter(|b| b.is_ascii_digit())
                    .count()
                    >= 6
        })
}

fn payload(command: ViewCommand) -> Result<Value, String> {
    Ok(match command {
        ViewCommand::Snapshot { generation } => {
            json!({"cmd":"snapshot","g":generation_token(&generation)?})
        }
        ViewCommand::Validate { generation } => {
            json!({"cmd":"validate","g":generation_token(&generation)?})
        }
        ViewCommand::Highlight { generation, id } => {
            json!({"cmd":"highlight","g":generation_token(&generation)?,"id":target_id(id)?})
        }
        ViewCommand::Verify { generation, id } => {
            json!({"cmd":"verify","g":generation_token(&generation)?,"id":target_id(id)?})
        }
        ViewCommand::Apply {
            generation,
            id,
            operation,
        } => {
            let g = generation_token(&generation)?;
            let id = target_id(id)?;
            match operation {
                Operation::Click => json!({"cmd":"apply","g":g,"id":id,"op":"click"}),
                Operation::Navigate => json!({"cmd":"apply","g":g,"id":id,"op":"navigate"}),
                Operation::Fill(text) if plain_text(&text) => json!({"cmd":"apply","g":g,"id":id,"op":"fill","text":text}),
                Operation::Fill(_) => return Err("Ввод допускается только для короткого обычного текста, без паролей, кодов и ссылок.".into()),
            }
        }
        ViewCommand::Clear => json!({"cmd":"clear"}),
    })
}

#[cfg(target_os = "macos")]
fn script(input: &Value) -> String {
    const SOURCE: &str = include_str!("../assets/agent_view.js");
    // The asset is a self-contained function expression; operation data is JSON
    // quoted by serde, never inserted as syntax or as HTML.
    format!(
        "(()=>{{const k='__rustleReviewedViewV1';\
         if (!Object.prototype.hasOwnProperty.call(globalThis,k))\
         Object.defineProperty(globalThis,k,{{value:({SOURCE})}});\
         return JSON.stringify(globalThis[k]({input}));}})()"
    )
}

#[cfg(target_os = "macos")]
fn result(serialized: &str) -> Result<Value, String> {
    if serialized.len() > 64 * 1024 {
        return Err("Недопустимый размер ответа изолированного окна.".into());
    }
    let output = serde_json::from_str::<Value>(serialized)
        .map_err(|_| "Некорректный ответ изолированного окна.")?;
    if output.get("ok").and_then(Value::as_bool) == Some(true) {
        Ok(output)
    } else {
        Err(match output.get("reason").and_then(Value::as_str) {
            Some("out_of_scope") => "На этой странице проверяемые действия недоступны.",
            Some("not_highlighted") => "Элемент больше не подсвечен; запросите новый просмотр.",
            Some("invalid_operation") => "Это действие не разрешено для данного элемента.",
            Some("input_rejected") => "Элемент не допускает такой ввод.",
            _ => "Страница или элемент изменились. Действие остановлено.",
        }
        .into())
    }
}

#[cfg(target_os = "macos")]
mod native {
    use super::{NOT_SUPPORTED, result, script};
    use block2::RcBlock;
    use objc2::{
        MainThreadMarker,
        rc::Retained,
        runtime::{AnyClass, AnyObject, NSObjectProtocol},
        sel,
    };
    use objc2_foundation::{NSError, NSString};
    use objc2_web_kit::WKContentWorld;
    use serde_json::Value;
    use std::cell::RefCell;
    use wry::{WebView, WebViewExtMacOS};

    thread_local! {
        static WORLD: RefCell<Option<Retained<WKContentWorld>>> = const { RefCell::new(None) };
    }

    pub(super) fn supported() -> bool {
        MainThreadMarker::new().is_some()
            && AnyClass::get(c"WKContentWorld")
                .is_some_and(|class| class.metaclass().responds_to(sel!(worldWithName:)))
    }

    pub(super) fn dispatch(
        view: &WebView,
        input: &Value,
        callback: impl FnOnce(Result<Value, String>) + 'static,
    ) -> Result<(), String> {
        let mtm = MainThreadMarker::new().ok_or(NOT_SUPPORTED)?;
        if !supported() {
            return Err(NOT_SUPPORTED.into());
        }
        let webview = view.webview();
        if !webview
            .respondsToSelector(sel!(evaluateJavaScript:inFrame:inContentWorld:completionHandler:))
        {
            return Err(NOT_SUPPORTED.into());
        }
        let world = WORLD.with(|slot| {
            slot.borrow_mut()
                .get_or_insert_with(|| {
                    // SAFETY: the Objective-C class and factory selector exist, and
                    // this thread owns the named WKContentWorld.
                    unsafe {
                        WKContentWorld::worldWithName(
                            &NSString::from_str("org.rustle.reviewed-actions.v1"),
                            mtm,
                        )
                    }
                })
                .clone()
        });
        let text = NSString::from_str(&script(input));
        let callback = RefCell::new(Some(callback));
        let completed = RcBlock::new(move |object: *mut AnyObject, error: *mut NSError| {
            let once = callback.borrow_mut().take();
            let Some(once) = once else {
                return;
            };
            if !error.is_null() {
                // A source-controlled error may contain secret strings. Do not expose it.
                once(Err("Изолированный запрос к вкладке не завершился.".into()));
                return;
            }
            // SAFETY: WK invokes the completion with a live object or NULL.
            let payload =
                unsafe { Retained::retain(object) }.and_then(|o| o.downcast::<NSString>().ok());
            once(
                payload
                    .ok_or_else(|| "Нет ответа изолированного окна.".to_owned())
                    .and_then(|s| result(&s.to_string())),
            );
        });
        // SAFETY: this is a retained, live content child on its main UI thread.
        // Passing nil as frame targets only the current main document. WebKit
        // copies the completion block; a named world never falls back to pageWorld.
        unsafe {
            webview.evaluateJavaScript_inFrame_inContentWorld_completionHandler(
                &text,
                None,
                &world,
                Some(&completed),
            );
        }
        Ok(())
    }
}

pub fn supported() -> bool {
    #[cfg(target_os = "macos")]
    {
        native::supported()
    }
    #[cfg(not(target_os = "macos"))]
    {
        false
    }
}

pub fn dispatch(
    view: &wry::WebView,
    command: ViewCommand,
    callback: impl FnOnce(Result<Value, String>) + 'static,
) -> Result<(), String> {
    let input = payload(command)?;
    #[cfg(target_os = "macos")]
    {
        native::dispatch(view, &input, callback)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (view, input, callback);
        Err(NOT_SUPPORTED.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn payload_is_bounded_and_never_accepts_a_locator_or_url() {
        for operation in [
            Operation::Click,
            Operation::Fill("Поиск обуви!".into()),
            Operation::Navigate,
        ] {
            let value = payload(ViewCommand::Apply {
                generation: "Gen-001".into(),
                id: 32,
                operation,
            })
            .unwrap();
            assert_eq!(value.get("id").and_then(Value::as_u64), Some(32));
            assert!(value.get("href").is_none());
            assert!(value.get("selector").is_none());
        }
        for operation in [Operation::Click, Operation::Navigate] {
            assert!(
                payload(ViewCommand::Apply {
                    generation: "test".into(),
                    id: 33,
                    operation
                })
                .is_err()
            );
        }
        for token in ["", "onClick()", "line\nbreak", "日本語"] {
            assert!(
                payload(ViewCommand::Snapshot {
                    generation: token.into()
                })
                .is_err()
            );
        }
    }

    #[test]
    fn fill_rejects_credentials_links_controls_and_long_values() {
        for text in [
            "person@example.com",
            "https://example.com",
            "one\nline",
            "  ",
            "Bearer hidden",
            "sk-example",
            "012345",
            "#selector",
            "<tag>",
            &"x".repeat(193),
        ] {
            assert!(!plain_text(text), "{text:?} must not reach the document");
        }
        assert!(plain_text("Фильтр по имени, test-2"));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn result_sanitizes_errors_originating_in_page_content() {
        assert_eq!(
            result(r#"{"ok":true,"targets":[]}"#).unwrap()["targets"]
                .as_array()
                .unwrap()
                .len(),
            0
        );
        for untrusted in ["", r#"{"ok":false,"reason":"secret-token"}"#] {
            assert!(!result(untrusted).unwrap_err().contains("secret-token"));
        }
    }
}
