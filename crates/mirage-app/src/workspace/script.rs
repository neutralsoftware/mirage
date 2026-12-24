//! Debug builds replay the steps in `MIRAGE_SCRIPT`, so screens can be reached and captured without
//! driving the user's keyboard or taking focus:
//! `MIRAGE_SCRIPT="wait:1500 cmd-k m a i n enter size:900x600"`.

use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use gpui::{Context, Keystroke, Pixels, Size, Window, px, size};

use super::Workspace;

pub fn start(window: &mut Window, cx: &mut Context<Workspace>) {
    let Ok(script) = std::env::var("MIRAGE_SCRIPT") else {
        return;
    };
    let wanted = Rc::new(Cell::new(window.viewport_size()));

    // macOS does not repaint covered windows, except when their size changes.
    let current = wanted.clone();
    cx.spawn_in(window, async move |_, cx| {
        for n in 0.. {
            cx.background_executor()
                .timer(Duration::from_millis(150))
                .await;
            let Size { width, height } = current.get();
            let nudge = px((n % 2) as f32);
            if cx
                .update(|window, _| window.resize(size(width, height + nudge)))
                .is_err()
            {
                return;
            }
        }
    })
    .detach();

    cx.spawn_in(window, async move |_, cx| {
        for step in script.split_whitespace() {
            let pause = step
                .strip_prefix("wait:")
                .and_then(|ms| ms.parse().ok())
                .unwrap_or(40);
            cx.background_executor()
                .timer(Duration::from_millis(pause))
                .await;
            if step.starts_with("wait:") {
                continue;
            }
            if let Some((width, height)) = step.strip_prefix("size:").and_then(|s| numbers(s, 'x'))
            {
                wanted.set(size(width, height));
                continue;
            }
            // `text:a\sb\nc` types two lines.
            let keys: Vec<String> = match step.strip_prefix("text:") {
                Some(text) => {
                    let text = text.replace("\\n", "\n").replace("\\s", " ");
                    let key = |c| match c {
                        '\n' => "shift-enter".to_string(),
                        ' ' => "space".to_string(),
                        c => c.to_string(),
                    };
                    text.chars().map(key).collect()
                }
                None => vec![step.to_string()],
            };
            for key in keys {
                match Keystroke::parse(&key) {
                    Ok(key) => {
                        let key = key.with_simulated_ime();
                        let _ = cx.update(|window, cx| window.dispatch_keystroke(key, cx));
                    }
                    Err(err) => eprintln!("MIRAGE_SCRIPT: {err}"),
                }
            }
        }
    })
    .detach();
}

fn numbers(text: &str, between: char) -> Option<(Pixels, Pixels)> {
    let (a, b) = text.split_once(between)?;
    Some((px(a.parse().ok()?), px(b.parse().ok()?)))
}
