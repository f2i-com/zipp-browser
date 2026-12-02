mod driver;
mod focus;
mod ime;
mod keyboard;
mod pointer;

use crate::util::Point;
use crate::traits_src::events::{DomEvent, DomEventData, PointerCoords, UiEvent};
pub use driver::{DomPatch, EventDriver, EventHandler, NoopEventHandler};
use focus::generate_focus_events;
pub(crate) use ime::handle_ime_event;
pub(crate) use keyboard::handle_keypress;
pub(crate) use pointer::{DragMode, ScrollAnimationState};
use pointer::{handle_click, handle_pointerdown, handle_pointermove, handle_pointerup};

use crate::{BaseDocument, events::pointer::handle_wheel};

#[inline]
fn adjust_coords_for_subdocument(
    coords: &mut PointerCoords,
    offset: Point<f32>,
    viewport_scroll: Point<f64>,
) {
    // `offset` is the sub-document container's position in parent document space,
    // and `coords.page_*` is the pointer in parent document space. Subtracting
    // gives the pointer's viewport-local position inside the sub-document even
    // when the parent document is scrolled.
    let local_x = coords.page_x - offset.x;
    let local_y = coords.page_y - offset.y;
    coords.client_x = local_x;
    coords.client_y = local_y;
    coords.page_x = local_x + viewport_scroll.x as f32;
    coords.page_y = local_y + viewport_scroll.y as f32;
}

pub(crate) fn handle_dom_event<F: FnMut(DomEvent)>(
    doc: &mut BaseDocument,
    event: &mut DomEvent,
    mut dispatch_event: F,
) {
    let target_node_id = event.target;

    // Handle forwarding event sub-document (guard against nodes removed by earlier handlers)
    let Some(node) = doc.nodes.get_mut(target_node_id) else {
        return;
    };
    let border_pos = node.absolute_position(0.0, 0.0);
    // Sub-documents are painted at their content box origin (inside border + padding).
    let pos = Point {
        x: border_pos.x + node.final_layout.content_box_x(),
        y: border_pos.y + node.final_layout.content_box_y(),
    };
    let mut set_focus = false;
    if let Some(sub_doc) = node.subdoc_mut() {
        let viewport_scroll = sub_doc.inner().viewport_scroll();
        // TODO: eliminate clone
        let ui_event = match event.data.clone() {
            DomEventData::PointerMove(mut event) => {
                adjust_coords_for_subdocument(&mut event.coords, pos, viewport_scroll);
                Some(UiEvent::PointerMove(event))
            }
            DomEventData::PointerDown(mut event) => {
                adjust_coords_for_subdocument(&mut event.coords, pos, viewport_scroll);
                set_focus = true;
                Some(UiEvent::PointerDown(event))
            }
            DomEventData::PointerUp(mut event) => {
                adjust_coords_for_subdocument(&mut event.coords, pos, viewport_scroll);
                set_focus = true;
                Some(UiEvent::PointerUp(event))
            }

            // Enter/leave events will be recreated by sub-document's event driver
            // based on move events; leaving the iframe clears its hover state.
            DomEventData::PointerEnter(_) => None,
            DomEventData::PointerLeave(_) => {
                sub_doc.inner_mut().clear_hover();
                None
            }
            DomEventData::PointerOver(_) => None,
            DomEventData::PointerOut(_) => None,

            // Mouse events will be recreated by sub-document's event driver
            // based pointer events
            DomEventData::MouseMove(_) => None,
            DomEventData::MouseDown(_) => None,
            DomEventData::MouseUp(_) => None,
            DomEventData::MouseEnter(_) => None,
            DomEventData::MouseLeave(_) => {
                sub_doc.inner_mut().clear_hover();
                None
            }
            DomEventData::MouseOver(_) => None,
            DomEventData::MouseOut(_) => None,

            DomEventData::KeyDown(data) => Some(UiEvent::KeyDown(data)),
            DomEventData::KeyUp(data) => Some(UiEvent::KeyUp(data)),
            DomEventData::Ime(data) => Some(UiEvent::Ime(data)),

            DomEventData::KeyPress(_) => None,
            DomEventData::Click(_) => None,
            DomEventData::ContextMenu(_) => None,
            DomEventData::DoubleClick(_) => None,
            DomEventData::Input(_) => None,
            DomEventData::Change(_) => None,
            DomEventData::Submit(_) => None,
            DomEventData::Wheel(mut data) => {
                adjust_coords_for_subdocument(&mut data.coords, pos, viewport_scroll);
                Some(UiEvent::Wheel(data))
            }
            DomEventData::Scroll(_) => None,
            DomEventData::Focus(_) => None,
            DomEventData::Blur(_) => {
                sub_doc.inner_mut().clear_focus();
                None
            }
            DomEventData::FocusIn(_) => None,
            DomEventData::FocusOut(_) => None,
            DomEventData::PointerLockLost => None,
            DomEventData::WindowBlur => None,
        };

        let mut sub_locked = None;
        if let Some(ui_event) = ui_event {
            sub_doc.handle_ui_event(ui_event);
            sub_locked = Some(sub_doc.inner().pointer_lock_node_id().is_some());
        }

        if let Some(is_locked) = sub_locked {
            if is_locked {
                doc.set_pointer_lock(Some(target_node_id));
            } else if doc.pointer_lock_node_id() == Some(target_node_id) {
                doc.set_pointer_lock(None);
            }
        }

        if set_focus {
            generate_focus_events(
                doc,
                &mut |doc| {
                    doc.set_focus_to(target_node_id);
                },
                &mut dispatch_event,
            );
        }

        return;
    }

    match &event.data {
        DomEventData::PointerMove(event) => {
            let changed = handle_pointermove(doc, target_node_id, event, dispatch_event);
            if changed {
                doc.shell_provider.request_paint();
            }
        }
        DomEventData::MouseMove(_) => {
            // Do nothing (handled in PointerMove)
        }
        DomEventData::PointerDown(event) => {
            handle_pointerdown(
                doc,
                target_node_id,
                event.page_x(),
                event.page_y(),
                event.mods,
                &mut dispatch_event,
            );
        }
        DomEventData::MouseDown(_) => {
            // Do nothing (handled in PointerDown)
        }
        DomEventData::PointerUp(event) => {
            handle_pointerup(doc, target_node_id, event, dispatch_event);
        }
        DomEventData::MouseUp(_) => {
            // Do nothing (handled in PointerUp)
        }
        DomEventData::Click(event) => {
            handle_click(doc, target_node_id, event, &mut dispatch_event);
        }
        DomEventData::KeyDown(event) => {
            handle_keypress(doc, target_node_id, event.clone(), dispatch_event);
        }
        DomEventData::KeyPress(_) => {
            // Do nothing (no default action)
        }
        DomEventData::KeyUp(_) => {
            // Do nothing (no default action)
        }
        DomEventData::Ime(event) => {
            handle_ime_event(doc, event.clone(), dispatch_event);
        }
        DomEventData::Input(_) => {
            // Do nothing (no default action)
        }
        DomEventData::Change(_) => {
            // Do nothing (no default action)
        }
        DomEventData::Submit(ev) => {
            // Default action for an uncanceled form `submit` event: perform native submission.
            let submitter_id = ev.submitter.unwrap_or(target_node_id);
            doc.submit_form(target_node_id, submitter_id);
        }
        DomEventData::ContextMenu(_) => {
            // TODO: Open context menu
        }
        DomEventData::DoubleClick(_) => {
            // Do nothing (no default action)
        }
        DomEventData::PointerEnter(_) => {
            // Do nothing (no default action)
        }
        DomEventData::PointerLeave(_) => {
            // Do nothing (no default action)
        }
        DomEventData::PointerOver(_) => {
            // Do nothing (no default action)
        }
        DomEventData::PointerOut(_) => {
            // Do nothing (no default action)
        }
        DomEventData::MouseEnter(_) => {
            // Do nothing (no default action)
        }
        DomEventData::MouseLeave(_) => {
            // Do nothing (no default action)
        }
        DomEventData::MouseOver(_) => {
            // Do nothing (no default action)
        }
        DomEventData::MouseOut(_) => {
            // Do nothing (no default action)
        }
        DomEventData::Scroll(_) => {
            // Handled elsewhere
        }
        DomEventData::Wheel(event) => {
            handle_wheel(doc, target_node_id, event.clone(), dispatch_event);
        }
        DomEventData::Focus(_) => {
            // Do nothing (no default action)
        }
        DomEventData::Blur(_) => {
            // Do nothing (no default action)
        }
        DomEventData::FocusIn(_) => {
            // Do nothing (no default action)
        }
        DomEventData::FocusOut(_) => {
            // Do nothing (no default action)
        }
        DomEventData::PointerLockLost | DomEventData::WindowBlur => {
            // Handled by EventHandler
        }
    }
}
