//! Input Method Editor (IME) event handling.

use markup5ever::local_name;

use crate::traits_src::events::{DomEvent, DomEventData, ImeEvent, InputEvent};

use crate::BaseDocument;

fn clamp_char_boundary(s: &str, idx: usize) -> usize {
    let mut i = idx.min(s.len());
    while i > 0 && !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

pub(crate) fn handle_ime_event<F: FnMut(DomEvent)>(
    doc: &mut BaseDocument,
    event: ImeEvent,
    mut dispatch_event: F,
) {
    let Some(node_id) = doc.focus_node_id else {
        return;
    };
    if crate::form::is_effectively_disabled(doc, node_id) {
        return;
    }
    let Some(node) = doc.nodes.get_mut(node_id) else {
        doc.focus_node_id = None;
        return;
    };
    let Some(el) = node.data.downcast_element_mut() else {
        return;
    };
    if el.attr(local_name!("readonly")).is_some() {
        return;
    }
    let Some(input_data) = el.text_input_data_mut() else {
        return;
    };
    let is_multiline = input_data.is_multiline;
    let editor = &mut input_data.editor;
    let mut font_ctx = doc.font_ctx.lock().unwrap();
    let mut driver = editor.driver(&mut font_ctx, &mut doc.layout_ctx);

    match event {
        ImeEvent::Enabled => { /* Do nothing */ }
        ImeEvent::Disabled => {
            driver.clear_compose();
            doc.shell_provider.request_redraw();
        }
        ImeEvent::Commit(text) => {
            driver.clear_compose();
            let clean = if is_multiline {
                text
            } else {
                text.replace(['\r', '\n'], "")
            };
            driver.insert_or_replace_selection(&clean);
            let value = input_data.editor.raw_text().to_string();
            drop(font_ctx);
            doc.note_text_content(&clean);
            dispatch_event(DomEvent::new(
                node_id,
                DomEventData::Input(InputEvent { value }),
            ));
            doc.scroll_caret_into_view(node_id, &mut dispatch_event);
            doc.shell_provider.request_redraw();
        }
        ImeEvent::Preedit(text, cursor) => {
            if text.is_empty() {
                driver.clear_compose();
            } else {
                let safe_cursor = cursor.map(|(a, b)| {
                    let s = clamp_char_boundary(&text, a);
                    let e = clamp_char_boundary(&text, b);
                    if s <= e { (s, e) } else { (e, s) }
                });
                driver.set_compose(&text, safe_cursor);
            }
            doc.shell_provider.request_redraw();
        }
        ImeEvent::DeleteSurrounding {
            before_bytes,
            after_bytes,
        } => {
            let _ = before_bytes;
            let _ = after_bytes;
            // TODO
        }
    }
    #[cfg(feature = "tracing")]
    tracing::debug!(node_id, "Sent ime event");
}
