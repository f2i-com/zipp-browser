//! Keyboard event processing and dispatch.

use crate::{
    BaseDocument,
    node::{TextBrush, TextInputData},
    traversal::TreeTraverser,
};
use crate::traits_src::{
    events::{InputEvent, KeyEvent, DomEvent, DomEventData, SubmitEvent},
    shell::ShellProvider,
};
use super::focus::generate_focus_events;
use keyboard_types::{Key, Modifiers};
use markup5ever::local_name;
use parley::{FontContext, LayoutContext};

// TODO: support keypress events
enum GeneratedEvent {
    Input,
    Select,
    Submit,
}

pub(crate) fn handle_keypress<F: FnMut(DomEvent)>(
    doc: &mut BaseDocument,
    target: usize,
    event: KeyEvent,
    mut dispatch_event: F,
) {
    if event.key == Key::Tab {
        if event.state.is_pressed() {
            let backward = event.modifiers.contains(Modifiers::SHIFT);
            generate_focus_events(
                doc,
                &mut |doc| {
                    if backward {
                        doc.focus_prev_node();
                    } else {
                        doc.focus_next_node();
                    }
                },
                &mut dispatch_event,
            );
            doc.shell_provider.request_paint();
        }
        return;
    }

    // Handle copy (Ctrl+C/Cmd+C) for text selection when no text input is focused
    if event.state.is_pressed() {
        let action_mod = event.modifiers.contains(ACTION_MOD);
        if action_mod {
            if let Key::Character(c) = &event.key {
                if c.to_lowercase() == "c" {
                    // Check if we have a text selection (and no focused text input)
                    let has_focused_text_input = doc.focus_node_id.is_some_and(|id| {
                        doc.get_node(id)
                            .and_then(|n| n.element_data())
                            .is_some_and(|e| e.text_input_data().is_some())
                    });

                    if !has_focused_text_input {
                        if let Some(text) = doc.get_selected_text() {
                            let _ = doc.shell_provider.set_clipboard_text(text);
                            return;
                        }
                    }
                }
            }
        }
    }

    // Scrolling from the keyboard, as in any browser: arrows, Page Up/Down,
    // Space (Shift+Space back) and Home/End -- unless a text field has the keys.
    // This is keydown's default action, so a page that handled the key and
    // called preventDefault never gets here.
    if event.state.is_pressed() {
        // While pointer lock is active (e.g. a 3D game capturing WASD/Space/Arrows),
        // suppress default viewport scrolling and button Space/Enter activation.
        if doc.pointer_lock_node_id().is_some() {
            return;
        }
        let has_focused_text_input = doc.focus_node_id.is_some_and(|id| {
            doc.get_node(id)
                .and_then(|n| n.element_data())
                .is_some_and(|e| e.text_input_data().is_some())
        });
        if !has_focused_text_input {
            // Keyboard activation of focused interactive controls (Enter on buttons/links/inputs,
            // Space on buttons/checkboxes/radios) before falling back to viewport Space scroll.
            if let Some(focus_id) = doc.focus_node_id
                && focus_id == target
                && !crate::form::is_effectively_disabled(doc, focus_id)
            {
                let activate = doc.get_node(focus_id).and_then(|n| n.element_data()).is_some_and(|el| {
                    let is_enter = event.key == Key::Enter;
                    let is_space = matches!(&event.key, Key::Character(c) if c == " ");
                    match el.name.local {
                        local_name!("button") => is_enter || is_space,
                        local_name!("a") => is_enter && el.attr(local_name!("href")).is_some(),
                        local_name!("input") => {
                            let t = el.attr(local_name!("type")).map(str::to_ascii_lowercase);
                            match t.as_deref() {
                                Some("checkbox" | "radio") => is_space,
                                Some("submit" | "button" | "reset" | "image") => is_enter || is_space,
                                _ => false,
                            }
                        }
                        _ => false,
                    }
                });
                if activate {
                    let syn_click = doc.nodes[focus_id].synthetic_click_event_data(event.modifiers);
                    dispatch_event(DomEvent::new(focus_id, DomEventData::Click(syn_click)));
                    return;
                }
            }

            const LINE: f64 = 40.0;
            let viewport_height = doc.viewport.window_size.1 as f64 / doc.viewport.scale() as f64;
            // A screenful, less a little overlap to keep your place.
            let page = (viewport_height * 0.875).max(LINE);
            let back = event.modifiers.contains(Modifiers::SHIFT);
            let delta = match &event.key {
                Key::ArrowDown => Some(LINE),
                Key::ArrowUp => Some(-LINE),
                Key::PageDown => Some(page),
                Key::PageUp => Some(-page),
                Key::Character(c) if c == " " => Some(if back { -page } else { page }),
                Key::Home => Some(-doc.viewport_scroll().y),
                Key::End => Some(f64::MAX / 4.0),
                _ => None,
            };
            if let Some(delta) = delta {
                // `scroll_viewport_by` takes a wheel delta: positive moves up.
                if doc.scroll_viewport_by_has_changed(0.0, -delta) {
                    doc.emit_viewport_scroll_event(&mut dispatch_event);
                    doc.shell_provider.request_paint();
                }
                return;
            }
        }
    }

    if let Some(node_id) = doc.focus_node_id {
        if target != node_id {
            return;
        }

        if crate::form::is_effectively_disabled(doc, node_id) {
            return;
        }
        let Some(node) = doc.nodes.get_mut(node_id) else {
            return;
        };
        let Some(element_data) = node.element_data_mut() else {
            return;
        };
        let readonly = element_data.attr(local_name!("readonly")).is_some();
        // What a password field holds does not go to the clipboard: it would
        // come out of the next paste, in plain sight.
        let secret = element_data
            .attr(local_name!("type"))
            .is_some_and(|t| t.eq_ignore_ascii_case("password"));

        if let Some(input_data) = element_data.text_input_data_mut() {
            let generated_event = apply_keypress_event(
                input_data,
                &mut doc.font_ctx.lock().unwrap(),
                &mut doc.layout_ctx,
                &*doc.shell_provider,
                event,
                secret,
                readonly,
            );

            if let Some(generated_event) = generated_event {
                match generated_event {
                    GeneratedEvent::Input => {
                        let value = input_data.editor.raw_text().to_string();
                        doc.note_text_content(&value);
                        dispatch_event(DomEvent::new(
                            node_id,
                            DomEventData::Input(InputEvent { value }),
                        ));
                        doc.shell_provider.request_redraw();
                    }
                    GeneratedEvent::Select => {
                        doc.shell_provider.request_paint();
                    }
                    GeneratedEvent::Submit => {
                        implicit_form_submission(doc, target, &mut dispatch_event);
                        return;
                    }
                }
                doc.scroll_caret_into_view(node_id, &mut dispatch_event);
            }
        }
    }
}

#[cfg(target_os = "macos")]
const ACTION_MOD: Modifiers = Modifiers::SUPER;
#[cfg(not(target_os = "macos"))]
const ACTION_MOD: Modifiers = Modifiers::CONTROL;

fn apply_keypress_event(
    input_data: &mut TextInputData,
    font_ctx: &mut FontContext,
    layout_ctx: &mut LayoutContext<TextBrush>,
    shell_provider: &dyn ShellProvider,
    event: KeyEvent,
    secret: bool,
    readonly: bool,
) -> Option<GeneratedEvent> {
    // Do nothing if it is a keyup event
    if !event.state.is_pressed() {
        return None;
    }

    let mods = event.modifiers;
    let shift = mods.contains(Modifiers::SHIFT);
    let action_mod = mods.contains(ACTION_MOD);

    let is_multiline = input_data.is_multiline;
    let editor = &mut input_data.editor;
    let mut driver = editor.driver(font_ctx, layout_ctx);
    match event.key {
        Key::Character(c)
            if action_mod
                && (c.eq_ignore_ascii_case("c")
                    || c.eq_ignore_ascii_case("x")
                    || c.eq_ignore_ascii_case("v")) =>
        {
            match c.to_ascii_lowercase().as_str() {
                "c" | "x" if secret => return None,
                "c" => {
                    if let Some(text) = driver.editor.selected_text() {
                        let _ = shell_provider.set_clipboard_text(text.to_owned());
                    }
                    return None;
                }
                "x" => {
                    if let Some(text) = driver.editor.selected_text() {
                        let _ = shell_provider.set_clipboard_text(text.to_owned());
                        if !readonly {
                            driver.delete_selection();
                            return Some(GeneratedEvent::Input);
                        }
                    }
                    return None;
                }
                "v" => {
                    if readonly {
                        return None;
                    }
                    let text = shell_provider.get_clipboard_text().unwrap_or_default();
                    if is_multiline {
                        driver.insert_or_replace_selection(&text);
                    } else {
                        let clean = text.replace(['\r', '\n'], "");
                        driver.insert_or_replace_selection(&clean);
                    }
                    return Some(GeneratedEvent::Input);
                }
                _ => unreachable!(),
            }
        }
        Key::Character(c) if action_mod && matches!(c.to_lowercase().as_str(), "a") => {
            if shift {
                driver.collapse_selection()
            } else {
                driver.select_all()
            }
            return Some(GeneratedEvent::Select);
        }
        Key::ArrowLeft => {
            if action_mod {
                if shift {
                    driver.select_word_left()
                } else {
                    driver.move_word_left()
                }
            } else if shift {
                driver.select_left()
            } else {
                driver.move_left()
            }
            return Some(GeneratedEvent::Select);
        }
        Key::ArrowRight => {
            if action_mod {
                if shift {
                    driver.select_word_right()
                } else {
                    driver.move_word_right()
                }
            } else if shift {
                driver.select_right()
            } else {
                driver.move_right()
            }
            return Some(GeneratedEvent::Select);
        }
        Key::ArrowUp => {
            if shift {
                driver.select_up()
            } else {
                driver.move_up()
            }
            return Some(GeneratedEvent::Select);
        }
        Key::ArrowDown => {
            if shift {
                driver.select_down()
            } else {
                driver.move_down()
            }
            return Some(GeneratedEvent::Select);
        }
        Key::Home => {
            if action_mod {
                if shift {
                    driver.select_to_text_start()
                } else {
                    driver.move_to_text_start()
                }
            } else if shift {
                driver.select_to_line_start()
            } else {
                driver.move_to_line_start()
            }
            return Some(GeneratedEvent::Select);
        }
        Key::End => {
            if action_mod {
                if shift {
                    driver.select_to_text_end()
                } else {
                    driver.move_to_text_end()
                }
            } else if shift {
                driver.select_to_line_end()
            } else {
                driver.move_to_line_end()
            }
            return Some(GeneratedEvent::Select);
        }
        Key::Delete => {
            if readonly {
                return None;
            }
            if action_mod {
                driver.delete_word()
            } else {
                driver.delete()
            }
            return Some(GeneratedEvent::Input);
        }
        Key::Backspace => {
            if readonly {
                return None;
            }
            if action_mod {
                driver.backdelete_word()
            } else {
                driver.backdelete()
            }
            return Some(GeneratedEvent::Input);
        }
        Key::Character(c) if c == "\n" => {
            if is_multiline {
                if readonly {
                    return None;
                }
                driver.insert_or_replace_selection("\n");
                return Some(GeneratedEvent::Input);
            } else {
                return Some(GeneratedEvent::Submit);
            }
        }
        Key::Enter => {
            if is_multiline {
                if readonly {
                    return None;
                }
                driver.insert_or_replace_selection("\n");
                return Some(GeneratedEvent::Input);
            } else {
                return Some(GeneratedEvent::Submit);
            }
        }
        Key::Character(s) => {
            if readonly
                || mods.contains(Modifiers::CONTROL)
                || mods.contains(Modifiers::META)
                || mods.contains(Modifiers::ALT)
            {
                return None;
            }
            driver.insert_or_replace_selection(&s);
            return Some(GeneratedEvent::Input);
        }
        _ => {}
    };

    None
}

/// Per HTML §4.10.21.2 (Implicit submission):
/// 1. If the form has a default submit button (first submit button in tree order
///    owned by the form), submit using that button (unless disabled) regardless of
///    how many text/password fields the form contains (e.g. username + password login!).
/// 2. Only when the form has NO default submit button does having >1 blocking text
///    input prevent implicit submission.
/// 3. Always dispatches a cancelable `Submit` DOM event first so JS `onSubmit`
///    handlers (React/Vue/vanilla) run before native submission.
fn implicit_form_submission<F: FnMut(DomEvent)>(
    doc: &BaseDocument,
    text_target: usize,
    dispatch_event: &mut F,
) {
    let Some(&form_owner_id) = doc.controls_to_form.get(&text_target) else {
        return;
    };

    // Step 1: Find the form's default button in tree order.
    let default_button = TreeTraverser::new(doc).find(|&node_id| {
        if doc.controls_to_form.get(&node_id) != Some(&form_owner_id) {
            return false;
        }
        doc.nodes.get(node_id).and_then(|n| n.element_data()).is_some_and(|el| {
            el.is_submit_button()
                || (el.name.local == local_name!("input")
                    && el.attr(local_name!("type")).is_some_and(|t| {
                        t.eq_ignore_ascii_case("submit") || t.eq_ignore_ascii_case("image")
                    }))
        })
    });

    if let Some(btn_id) = default_button {
        if crate::form::is_effectively_disabled(doc, btn_id) {
            return;
        }
        dispatch_event(DomEvent::new(
            form_owner_id,
            DomEventData::Submit(SubmitEvent {
                submitter: Some(btn_id),
            }),
        ));
        return;
    }

    // Step 2: No default submit button -> only implicitly submit if <= 1 blocking input.
    let blocking_inputs = doc
        .controls_to_form
        .iter()
        .filter(|(_control_id, form_id)| **form_id == form_owner_id)
        .filter_map(|(control_id, _)| doc.nodes.get(*control_id).and_then(|n| n.element_data()))
        .filter(|element_data| {
            element_data.name.local == local_name!("input")
                && matches!(
                    element_data
                        .attr(local_name!("type"))
                        .unwrap_or("text")
                        .to_ascii_lowercase()
                        .as_str(),
                    "text"
                        | "search"
                        | "email"
                        | "url"
                        | "tel"
                        | "password"
                        | "date"
                        | "month"
                        | "week"
                        | "time"
                        | "datetime-local"
                        | "number"
                )
        })
        .count();
    if blocking_inputs > 1 {
        return;
    }

    dispatch_event(DomEvent::new(
        form_owner_id,
        DomEventData::Submit(SubmitEvent { submitter: None }),
    ));
}
