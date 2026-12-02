//! HTML form handling: submission, entry construction, and encoding.
//!
//! Implements the form submission algorithm per the HTML specification, including:
//! - Resetting form ownership ([`BaseDocument::reset_form_owner`])
//! - Constructing the entry list from form controls
//! - URL-encoding, multipart, and text/plain encoding
//! - GET and POST submission for `http`, `https`, `data`, and `mailto` schemes

use markup5ever::{LocalName, local_name};

use crate::{
    BaseDocument, ElementData,
    traversal::{AncestorTraverser, TreeTraverser},
};
use crate::traits_src::{
    navigation::NavigationOptions,
    net::{Body, Entry, EntryValue, FormData, Method},
};
use core::str::FromStr;
use std::fmt::Display;

/// Characters that must be percent-encoded in URL query strings.
///
/// <https://url.spec.whatwg.org/#default-encode-set>
const DEFAULT_ENCODE_SET: percent_encoding::AsciiSet = percent_encoding::CONTROLS
    // Query Set
    .add(b' ')
    .add(b'"')
    .add(b'#')
    .add(b'<')
    .add(b'>')
    // Path Set
    .add(b'?')
    .add(b'`')
    .add(b'{')
    .add(b'}');

impl BaseDocument {
    /// Resets the form owner for a given node by either using an explicit form attribute
    /// or finding the nearest ancestor form element.
    ///
    /// # Arguments
    /// * `node_id` - The ID of the node whose form owner needs to be reset.
    ///
    /// <https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#reset-the-form-owner>
    pub fn reset_form_owner(&mut self, node_id: usize) {
        let node = &self.nodes[node_id];
        let Some(element) = node.element_data() else {
            return;
        };

        // First try explicit form attribute
        let final_owner_id = element
            .attr(local_name!("form"))
            .and_then(|owner| self.nodes_to_id.get(owner))
            .copied()
            .filter(|owner_id| {
                self.get_node(*owner_id)
                    .is_some_and(|node| node.data.is_element_with_tag_name(&local_name!("form")))
            })
            .or_else(|| {
                AncestorTraverser::new(self, node_id).find(|ancestor_id| {
                    self.nodes[*ancestor_id]
                        .data
                        .is_element_with_tag_name(&local_name!("form"))
                })
            });

        if let Some(final_owner_id) = final_owner_id {
            self.controls_to_form.insert(node_id, final_owner_id);
        } else {
            self.controls_to_form.remove(&node_id);
        }
    }

    /// Submits a form with the given form node ID and submitter node ID.
    ///
    /// Constructs the entry list, determines the method/action/enctype (possibly
    /// overridden by `formmethod`/`formaction`/`formenctype` on the submitter),
    /// encodes the data, and delegates to the navigation provider.
    ///
    /// # Arguments
    /// * `node_id` - The ID of the form node to submit.
    /// * `submitter_id` - The ID of the node that triggered the submission.
    ///
    /// <https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#form-submission-algorithm>
    pub fn submit_form(&self, node_id: usize, submitter_id: usize) {
        let Some(node) = self.nodes.get(node_id) else {
            return;
        };
        let Some(element) = node.element_data() else {
            return;
        };

        let entry = construct_entry_list(self, node_id, submitter_id);

        let method = get_form_attr(
            self,
            element,
            local_name!("method"),
            submitter_id,
            local_name!("formmethod"),
        )
        .and_then(|method| method.parse::<FormMethod>().ok())
        .unwrap_or(FormMethod::Get);

        let action = get_form_attr(
            self,
            element,
            local_name!("action"),
            submitter_id,
            local_name!("formaction"),
        )
        .unwrap_or_default();

        let Some(mut parsed_action) = self.try_resolve_url(action) else {
            return;
        };

        let scheme = parsed_action.scheme();

        let enctype = get_form_attr(
            self,
            element,
            local_name!("enctype"),
            submitter_id,
            local_name!("formenctype"),
        )
        .and_then(|enctype| enctype.parse::<RequestContentType>().ok())
        .unwrap_or(RequestContentType::FormUrlEncoded);

        let mut post_resource = Body::Empty;

        match (scheme, method) {
            // `file:` is not in the spec's table, but browsers submit to it as to
            // http: a page opened from disk keeps working forms (the address bar
            // among them, whose form posts back to the current page).
            ("http" | "https" | "data" | "file" | "zipp" | "zipp-settings", FormMethod::Get) => {
                let pairs = convert_to_list_of_name_value_pairs(entry);
                let mut query = String::new();
                url::form_urlencoded::Serializer::new(&mut query).extend_pairs(pairs);
                parsed_action.set_query(Some(&query));
            }
            ("http" | "https", FormMethod::Post) => {
                // Normalize line endings on all string entries per HTML §4.10.21.4.
                let normalized = FormData(
                    entry
                        .0
                        .into_iter()
                        .map(|Entry { name, value }| {
                            let name = normalize_line_endings(&name);
                            let value = match value {
                                EntryValue::String(s) => EntryValue::String(normalize_line_endings(&s)),
                                other => other,
                            };
                            Entry { name, value }
                        })
                        .collect(),
                );
                post_resource = Body::Form(normalized);
            }
            ("mailto", FormMethod::Get) => {
                let pairs = convert_to_list_of_name_value_pairs(entry);
                parsed_action.query_pairs_mut().extend_pairs(pairs);
            }
            ("mailto", FormMethod::Post) => {
                let pairs = convert_to_list_of_name_value_pairs(entry);
                let body = match enctype {
                    RequestContentType::TextPlain => {
                        let body = encode_text_plain(&pairs);
                        percent_encoding::utf8_percent_encode(&body, &DEFAULT_ENCODE_SET)
                            .to_string()
                    }
                    _ => {
                        let mut body = String::new();
                        url::form_urlencoded::Serializer::new(&mut body).extend_pairs(pairs);
                        body
                    }
                };
                let mut query = if let Some(query) = parsed_action.query() {
                    let mut query = query.to_string();
                    query.push('&');
                    query
                } else {
                    String::new()
                };
                query.push_str("body=");
                query.push_str(&body);
                parsed_action.set_query(Some(&query));
            }
            _ => {
                #[cfg(feature = "tracing")]
                tracing::warn!(
                    "Scheme {} with method {:?} is not implemented",
                    scheme,
                    method
                );
                return;
            }
        }

        let method = method.try_into().unwrap_or_default();

        let navigation_options =
            NavigationOptions::new(parsed_action, enctype.to_string(), self.id())
                .set_document_resource(post_resource)
                .set_method(method);

        self.navigation_provider.navigate_to(navigation_options)
    }
}

// ---------------------------------------------------------------------------
// Entry list construction
// ---------------------------------------------------------------------------

/// Constructs a list of form entries from form controls.
///
/// Iterates over all nodes in tree order, collecting entries for controls that
/// belong to the given form and are not disabled or otherwise excluded.
///
/// # Arguments
/// * `doc` - Reference to the base document.
/// * `form_id` - ID of the form element.
/// * `submitter_id` - ID of the element that triggered form submission.
///
/// # Returns
/// A [`FormData`] containing all valid form control entries.
///
/// <https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#constructing-the-form-data-set>
/// Returns `true` if `node_id` is disabled directly OR inside a disabled `<fieldset>`
/// (excluding descendants of that fieldset's first `<legend>` child) per HTML §4.10.18.5.
pub(crate) fn is_effectively_disabled(doc: &BaseDocument, node_id: usize) -> bool {
    if doc
        .get_node(node_id)
        .and_then(|n| n.element_data())
        .is_some_and(|el| el.attr(local_name!("disabled")).is_some())
    {
        return true;
    }
    let mut prev_id = node_id;
    let mut cur = doc.get_node(node_id).and_then(|n| n.parent);
    while let Some(anc_id) = cur {
        let Some(anc) = doc.get_node(anc_id) else {
            break;
        };
        if let Some(el) = anc.element_data()
            && el.name.local == local_name!("fieldset")
            && el.attr(local_name!("disabled")).is_some()
        {
            let first_legend = anc.children.iter().copied().find(|&cid| {
                doc.get_node(cid)
                    .and_then(|n| n.element_data())
                    .is_some_and(|cel| cel.name.local == local_name!("legend"))
            });
            if first_legend != Some(prev_id) {
                return true;
            }
        }
        prev_id = anc_id;
        cur = anc.parent;
    }
    false
}

fn construct_entry_list(doc: &BaseDocument, form_id: usize, submitter_id: usize) -> FormData {
    let mut entry_list = FormData::new();

    let mut create_entry = |name: &str, value: EntryValue| {
        entry_list.0.push(Entry {
            name: name.to_string(),
            value,
        });
    };

    /// Returns `true` if the given node has a `<datalist>` ancestor.
    fn datalist_ancestor(doc: &BaseDocument, node_id: usize) -> bool {
        AncestorTraverser::new(doc, node_id).any(|node_id| {
            doc.nodes[node_id]
                .data
                .is_element_with_tag_name(&local_name!("datalist"))
        })
    }

    // For each element field in controls, in tree order:
    for control_id in TreeTraverser::new(doc) {
        let Some(node) = doc.get_node(control_id) else {
            continue;
        };
        let Some(element) = node.element_data() else {
            continue;
        };

        // Check if the form owner is same as form_id
        if doc
            .controls_to_form
            .get(&control_id)
            .map(|owner_id| *owner_id != form_id)
            .unwrap_or(true)
        {
            continue;
        }

        let element_type = element.attr(local_name!("type")).map(str::to_ascii_lowercase);
        let type_str = element_type.as_deref();

        //  If any of the following are true:
        //   field has a datalist element ancestor;
        //   field is disabled (directly or via ancestor `<fieldset disabled>`);
        //   field is a button but it is not submitter;
        //   field is an input element whose type attribute is in the Checkbox state and whose checkedness is false; or
        //   field is an input element whose type attribute is in the Radio Button state and whose checkedness is false,
        //  then continue.
        if datalist_ancestor(doc, node.id)
            || is_effectively_disabled(doc, node.id)
            || (element.name.local == local_name!("button") && node.id != submitter_id)
            || element.name.local == local_name!("input")
                && ((matches!(type_str, Some("checkbox" | "radio"))
                    && !element.checkbox_input_checked().unwrap_or(false))
                    || matches!(type_str, Some("button" | "reset"))
                    || (type_str == Some("submit") && node.id != submitter_id))
        {
            continue;
        }

        // If the field element is an input element whose type attribute is in the Image Button state:
        if element.name.local == local_name!("input") && type_str == Some("image") {
            if node.id != submitter_id {
                continue;
            }
            let prefix = element
                .attr(local_name!("name"))
                .filter(|s| !s.is_empty())
                .map(|n| format!("{n}."))
                .unwrap_or_default();
            create_entry(&format!("{prefix}x"), "0".into());
            create_entry(&format!("{prefix}y"), "0".into());
            continue;
        }

        // If either the field element does not have a name attribute specified, or its name attribute's value is the empty string, then continue.
        let Some(name) = element
            .attr(local_name!("name"))
            .filter(|str| !str.is_empty())
        else {
            continue;
        };

        // Select element: emit each enabled selected `<option>`'s value (or text content),
        // falling back to the first enabled option for non-multiple selects per HTML spec.
        if element.name.local == local_name!("select") {
            let multiple = element.attr(local_name!("multiple")).is_some();
            let mut options = Vec::new();
            let mut stack: Vec<usize> = node.children.iter().rev().copied().collect();
            while let Some(cid) = stack.pop() {
                let Some(cnode) = doc.get_node(cid) else { continue };
                if let Some(cel) = cnode.element_data() {
                    if cel.attr(local_name!("disabled")).is_some() {
                        continue;
                    }
                    if cel.name.local == local_name!("option") {
                        options.push(cid);
                        continue;
                    }
                }
                for &grand in cnode.children.iter().rev() {
                    stack.push(grand);
                }
            }
            let mut emitted = false;
            for &oid in &options {
                let onode = &doc.nodes[oid];
                if onode.attr(local_name!("selected")).is_some() {
                    let val = onode
                        .attr(local_name!("value"))
                        .map(str::to_string)
                        .unwrap_or_else(|| onode.text_content());
                    create_entry(name, val.as_str().into());
                    emitted = true;
                    if !multiple {
                        break;
                    }
                }
            }
            if !emitted && !multiple && let Some(&oid) = options.first() {
                let onode = &doc.nodes[oid];
                let val = onode
                    .attr(local_name!("value"))
                    .map(str::to_string)
                    .unwrap_or_else(|| onode.text_content());
                create_entry(name, val.as_str().into());
            }
            continue;
        }

        // Checkbox / Radio: default value is "on" when value attribute is absent.
        if element.name.local == local_name!("input")
            && matches!(type_str, Some("checkbox" | "radio"))
        {
            let value = element.attr(local_name!("value")).unwrap_or("on");
            create_entry(name, value.into());
            continue;
        }
        // File Upload state
        #[cfg(feature = "file_input")]
        if element.name.local == local_name!("input") && type_str == Some("file") {
            let Some(files) = element.file_data() else {
                create_entry(name, EntryValue::EmptyFile);
                continue;
            };
            if files.is_empty() {
                create_entry(name, EntryValue::EmptyFile);
            } else {
                for path_buf in files.iter() {
                    create_entry(name, path_buf.clone().into());
                }
            }
            continue;
        }
        // Hidden `_charset_` input
        if element.name.local == local_name!("input")
            && type_str == Some("hidden")
            && name.eq_ignore_ascii_case("_charset_")
        {
            create_entry(name, "UTF-8".into());
        } else if let Some(text) = element.text_input_data() {
            create_entry(name, text.editor.text().to_string().as_str().into());
        } else if let Some(value) = element.attr(local_name!("value")) {
            create_entry(name, value.into());
        } else if element.name.local == local_name!("button")
            || (element.name.local == local_name!("input")
                && matches!(type_str, Some("submit" | "hidden")))
        {
            // Per HTML §4.10.21.4, named submit buttons and hidden inputs without a
            // `value` attribute still contribute `(name, "")`.
            create_entry(name, "".into());
        }
    }
    entry_list
}

// ---------------------------------------------------------------------------
// Helper: attribute lookup with submitter override
// ---------------------------------------------------------------------------

/// Looks up a form attribute, preferring the submitter's override attribute if present.
///
/// For example, if `form_local` is `method` and `submitter_local` is `formmethod`,
/// the submitter's `formmethod` takes precedence over the form's `method`.
fn get_form_attr<'a>(
    doc: &'a BaseDocument,
    form: &'a ElementData,
    form_local: impl PartialEq<LocalName>,
    submitter_id: usize,
    submitter_local: impl PartialEq<LocalName>,
) -> Option<&'a str> {
    get_submitter_attr(doc, submitter_id, submitter_local).or_else(|| form.attr(form_local))
}

/// Returns the value of the given attribute on the submitter element,
/// but only if the submitter is a `<button type="submit">`.
fn get_submitter_attr(
    doc: &BaseDocument,
    submitter_id: usize,
    local_name: impl PartialEq<LocalName>,
) -> Option<&str> {
    doc.get_node(submitter_id)
        .and_then(|node| node.element_data())
        .and_then(|element_data| {
            let is_submitter = element_data.is_submit_button()
                || (element_data.name.local == local_name!("input")
                    && element_data.attr(local_name!("type")).is_some_and(|t| {
                        t.eq_ignore_ascii_case("submit") || t.eq_ignore_ascii_case("image")
                    }));
            if is_submitter {
                element_data.attr(local_name)
            } else {
                None
            }
        })
}

// ---------------------------------------------------------------------------
// Form method / enctype enums
// ---------------------------------------------------------------------------

/// The HTTP method for a form submission (`GET`, `POST`, or `dialog`).
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
enum FormMethod {
    Get,
    Post,
    Dialog,
}
impl FromStr for FormMethod {
    type Err = ();
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Ok(match s.to_lowercase().as_str() {
            "get" => FormMethod::Get,
            "post" => FormMethod::Post,
            "dialog" => FormMethod::Dialog,
            _ => return Err(()),
        })
    }
}
impl TryFrom<FormMethod> for Method {
    type Error = &'static str;
    fn try_from(method: FormMethod) -> Result<Self, Self::Error> {
        Ok(match method {
            FormMethod::Get => Method::GET,
            FormMethod::Post => Method::POST,
            FormMethod::Dialog => return Err("Dialog is not an HTTP method"),
        })
    }
}

/// Supported content types for form submission encoding.
#[derive(Debug, Clone)]
pub enum RequestContentType {
    /// `application/x-www-form-urlencoded`
    FormUrlEncoded,
    /// `multipart/form-data`
    MultipartFormData,
    /// `text/plain`
    TextPlain,
}

impl FromStr for RequestContentType {
    type Err = ();
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let lower = s.trim().to_ascii_lowercase();
        Ok(match lower.as_str() {
            "application/x-www-form-urlencoded" => RequestContentType::FormUrlEncoded,
            "multipart/form-data" => RequestContentType::MultipartFormData,
            "text/plain" => RequestContentType::TextPlain,
            _ => return Err(()),
        })
    }
}

impl Display for RequestContentType {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RequestContentType::FormUrlEncoded => write!(f, "application/x-www-form-urlencoded"),
            RequestContentType::MultipartFormData => write!(f, "multipart/form-data"),
            RequestContentType::TextPlain => write!(f, "text/plain"),
        }
    }
}

// ---------------------------------------------------------------------------
// Encoding helpers
// ---------------------------------------------------------------------------

/// Converts the entry list to a vector of name-value pairs with normalized line endings.
///
/// <https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#converting-an-entry-list-to-a-list-of-name-value-pairs>
fn convert_to_list_of_name_value_pairs(form_data: FormData) -> Vec<(String, String)> {
    form_data
        .iter()
        .map(|Entry { name, value }| {
            let name = normalize_line_endings(name.as_ref());
            let value = normalize_line_endings(value.as_ref());
            (name, value)
        })
        .collect()
}

/// Normalizes line endings in a string according to the HTML spec.
///
/// Converts lone CR or LF characters to CRLF pairs, as required by the
/// form submission specification.
fn normalize_line_endings(input: &str) -> String {
    // Replace every occurrence of U+000D (CR) not followed by U+000A (LF),
    // and every occurrence of U+000A (LF) not preceded by U+000D (CR),
    // in value, by a string consisting of U+000D (CR) and U+000A (LF).

    let mut result = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();

    while let Some(current) = chars.next() {
        match (current, chars.peek()) {
            ('\r', Some('\n')) => {
                result.push_str("\r\n");
                chars.next();
            }
            ('\r' | '\n', _) => {
                result.push_str("\r\n");
            }
            _ => result.push(current),
        }
    }

    result
}

/// Encodes form data as `text/plain` per the HTML spec.
///
/// Each entry is encoded as `name=value\r\n`.
///
/// <https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#text/plain-encoding-algorithm>
fn encode_text_plain<T: AsRef<str>, U: AsRef<str>>(input: &[(T, U)]) -> String {
    let mut out = String::new();
    for (name, value) in input {
        out.push_str(name.as_ref());
        out.push('=');
        out.push_str(value.as_ref());
        out.push_str("\r\n");
    }
    out
}
