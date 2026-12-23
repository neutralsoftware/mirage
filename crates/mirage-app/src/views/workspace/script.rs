//! Debug builds replay the keystrokes in `MIRAGE_SCRIPT`, so screens can be reached and captured
//! without driving the user's keyboard: `MIRAGE_SCRIPT="wait:1500 cmd-k m a i n enter"`.

use std::time::Duration;

use gpui::{Context, Keystroke, Window};

use super::MirageWorkspace;

pub fn start(window: &mut Window, cx: &mut Context<MirageWorkspace>) {
    let Ok(script) = std::env::var("MIRAGE_SCRIPT") else {
        return;
    };
    cx.spawn_in(window, async move |_, cx| {
        for step in script.split_whitespace() {
            let pause = match step.strip_prefix("wait:") {
                Some(ms) => ms.parse().unwrap_or(500),
                None => 40,
            };
            cx.background_executor()
                .timer(Duration::from_millis(pause))
                .await;
            if step.starts_with("wait:") {
                continue;
            }
            match Keystroke::parse(step) {
                Ok(key) => {
                    let key = key.with_simulated_ime();
                    let _ = cx.update(|window, cx| window.dispatch_keystroke(key, cx));
                }
                Err(err) => eprintln!("MIRAGE_SCRIPT: {err}"),
            }
        }
    })
    .detach();
}
