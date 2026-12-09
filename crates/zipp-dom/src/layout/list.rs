use markup5ever::local_name;
use parley::FontFamily;
use style::computed_values::list_style_type::T as ListStyleType;
use style::{
    computed_values::list_style_position::T as ListStylePosition, counter_style::CounterStyle,
};

use crate::{
    BaseDocument,
    node::{ListItemLayout, ListItemLayoutPosition, Marker},
    stylo_to_parley,
};

pub(super) fn collect_list_item_children(
    doc: &mut BaseDocument,
    index: &mut i64,
    reversed: bool,
    node_id: usize,
) {
    // Fast zero-allocation skip for the ~98% of elements that have no list-item children.
    let has_list_work = doc.nodes[node_id].children.iter().any(|&cid| {
        let n = &doc.nodes[cid];
        n.primary_styles()
            .is_some_and(|s| s.get_box().display.is_list_item())
            || n.element_data().is_some_and(|el| el.list_item_data.is_some())
    });
    if !has_list_work {
        return;
    }
    let children = doc.nodes[node_id].children.clone();
    for child in children.into_iter() {
        // HTML §4.4.8: `<li value="N">` overrides the running ordinal.
        if let Some(explicit_val) = doc.nodes[child]
            .element_data()
            .and_then(|el| el.attr(local_name!("value")))
            .and_then(|s| s.trim().parse::<i64>().ok())
        {
            *index = explicit_val;
        }
        let display_val = *index;
        if let Some(layout) = node_list_item_child(doc, child, display_val) {
            let node = &mut doc.nodes[child];
            node.element_data_mut().unwrap().list_item_data = Some(Box::new(layout));
            if reversed {
                *index = index.saturating_sub(1);
            } else {
                *index = index.saturating_add(1);
            }
            let mut nested_idx = 1i64;
            collect_list_item_children(doc, &mut nested_idx, false, child);
        } else {
            // Unset marker in case it was previously set
            let node = &mut doc.nodes[child];
            if let Some(element_data) = node.element_data_mut() {
                element_data.list_item_data = None;
            }
        }
    }
}

// Return a child node which is of display: list-item
fn node_list_item_child(
    doc: &mut BaseDocument,
    child_id: usize,
    ordinal: i64,
) -> Option<ListItemLayout> {
    let node = &doc.nodes[child_id];

    // We only care about elements with display: list-item (li's have this automatically)
    if !node
        .primary_styles()
        .is_some_and(|style| style.get_box().display.is_list_item())
    {
        return None;
    }

    // Break on container elements when already in a list
    if node
        .element_data()
        .map(|element_data| {
            matches!(
                element_data.name.local,
                local_name!("ol") | local_name!("ul"),
            )
        })
        .unwrap_or(false)
    {
        return None;
    };

    let styles = node.primary_styles().unwrap();
    let list_style_type = styles.clone_list_style_type();
    let list_style_position = styles.clone_list_style_position();
    let marker = marker_for_style(list_style_type.clone(), ordinal)?;

    let position = match list_style_position {
        ListStylePosition::Inside => ListItemLayoutPosition::Inside,
        ListStylePosition::Outside => {
            let mut parley_style = stylo_to_parley::style(child_id, &styles);

            if let Some(font_family) = font_for_bullet_style(list_style_type) {
                parley_style.font_family = font_family;
            }

            // Create a parley tree builder
            let mut font_ctx = doc.font_ctx.lock().unwrap();
            let mut builder = doc.layout_ctx.tree_builder(
                &mut font_ctx,
                doc.viewport.scale(),
                true,
                &parley_style,
            );

            match &marker {
                Marker::Char(char) => {
                    let mut buf = [0u8; 4];
                    builder.push_text(char.encode_utf8(&mut buf));
                }
                Marker::String(str) => builder.push_text(str),
            };

            let mut layout = builder.build().0;
            let width = layout.calculate_content_widths().max;
            layout.break_all_lines(Some(width));

            ListItemLayoutPosition::Outside(Box::new(layout))
        }
    };

    Some(ListItemLayout { marker, position })
}

// Determine the marker to render for a given list style type (1-based `ordinal`).
#[inline]
fn marker_for_style(list_style_type: ListStyleType, ordinal: i64) -> Option<Marker> {
    let zero_based = ordinal.saturating_sub(1).max(0) as usize;
    Some(match list_style_type.0 {
        CounterStyle::None => return None,
        CounterStyle::Name(name) => match &*name.0 {
            "lower-alpha" | "lower-latin" => {
                if ordinal >= 1 {
                    let mut marker = String::new();
                    build_alpha_marker(zero_based, &mut marker);
                    Marker::String(format!("{marker}. "))
                } else {
                    Marker::String(format!("{ordinal}. "))
                }
            }
            "upper-alpha" | "upper-latin" => {
                if ordinal >= 1 {
                    let mut marker = String::new();
                    build_alpha_marker(zero_based, &mut marker);
                    Marker::String(format!("{}. ", marker.to_ascii_uppercase()))
                } else {
                    Marker::String(format!("{ordinal}. "))
                }
            }
            "lower-roman" => {
                if (1..=3999).contains(&ordinal) {
                    Marker::String(format!("{}. ", format_roman(ordinal as u32, false)))
                } else {
                    Marker::String(format!("{ordinal}. "))
                }
            }
            "upper-roman" => {
                if (1..=3999).contains(&ordinal) {
                    Marker::String(format!("{}. ", format_roman(ordinal as u32, true)))
                } else {
                    Marker::String(format!("{ordinal}. "))
                }
            }
            "lower-greek" => {
                if ordinal >= 1 {
                    Marker::String(format!("{}. ", format_greek(zero_based)))
                } else {
                    Marker::String(format!("{ordinal}. "))
                }
            }
            "decimal-leading-zero" => {
                if (0..=9).contains(&ordinal) {
                    Marker::String(format!("0{ordinal}. "))
                } else if (-9..=-1).contains(&ordinal) {
                    Marker::String(format!("-0{}. ", -ordinal))
                } else {
                    Marker::String(format!("{ordinal}. "))
                }
            }
            "decimal" => Marker::String(format!("{ordinal}. ")),
            "disc" => Marker::Char('•'),
            "circle" => Marker::Char('◦'),
            "square" => Marker::Char('▪'),
            "disclosure-open" => Marker::Char('▾'),
            "disclosure-closed" => Marker::Char('▸'),
            _ => Marker::Char('•'),
        },
        CounterStyle::String(atom_string) => Marker::String(atom_string.as_ref().to_string()),
        CounterStyle::Symbols { .. } => Marker::Char('•'),
    })
}

fn format_roman(mut n: u32, upper: bool) -> String {
    const TABLE: &[(u32, &str)] = &[
        (1000, "M"), (900, "CM"), (500, "D"), (400, "CD"),
        (100, "C"), (90, "XC"), (50, "L"), (40, "XL"),
        (10, "X"), (9, "IX"), (5, "V"), (4, "IV"), (1, "I"),
    ];
    let mut out = String::new();
    for &(val, sym) in TABLE {
        while n >= val {
            out.push_str(sym);
            n -= val;
        }
    }
    if upper { out } else { out.to_ascii_lowercase() }
}

fn format_greek(mut index: usize) -> String {
    const GREEK: [char; 24] = [
        'α', 'β', 'γ', 'δ', 'ε', 'ζ', 'η', 'θ', 'ι', 'κ', 'λ', 'μ',
        'ν', 'ξ', 'ο', 'π', 'ρ', 'σ', 'τ', 'υ', 'φ', 'χ', 'ψ', 'ω',
    ];
    let mut chars = Vec::new();
    loop {
        chars.push(GREEK[index % 24]);
        if index < 24 {
            break;
        }
        index = index / 24 - 1;
    }
    chars.into_iter().rev().collect()
}

// Override the font to our specific bullet font when rendering bullets
#[inline]
fn font_for_bullet_style(list_style_type: ListStyleType) -> Option<FontFamily<'static>> {
    if list_style_type.0.is_bullet() {
        return Some("Bullet, monospace, sans-serif".into());
    }

    None
}

const ALPHABET: [char; 26] = [
    'a', 'b', 'c', 'd', 'e', 'f', 'g', 'h', 'i', 'j', 'k', 'l', 'm', 'n', 'o', 'p', 'q', 'r', 's',
    't', 'u', 'v', 'w', 'x', 'y', 'z',
];

// Construct alphanumeric marker from index, appending characters when index exceeds powers of 26
fn build_alpha_marker(index: usize, str: &mut String) {
    let rem = index % 26;
    let sym = ALPHABET[rem];
    str.insert(0, sym);
    let rest = (index - rem) as i64 / 26 - 1;
    if rest >= 0 {
        build_alpha_marker(rest as usize, str);
    }
}

#[cfg(test)]
mod tests {
    use crate::node::Marker;
    use style::{
        Atom,
        counter_style::CounterStyle,
        values::{CustomIdent, computed::ListStyleType},
    };

    use super::marker_for_style;

    fn list_style(s: &str) -> ListStyleType {
        ListStyleType(CounterStyle::Name(CustomIdent(Atom::from(s))))
    }

    #[test]
    fn test_marker_for_disc() {
        let result = marker_for_style(ListStyleType::disc(), 1);
        assert_eq!(result, Some(Marker::Char('•')));
    }

    #[test]
    fn test_marker_for_decimal() {
        let result_1 = marker_for_style(list_style("decimal"), 1);
        let result_2 = marker_for_style(list_style("decimal"), 2);
        let result_zero = marker_for_style(list_style("decimal"), 0);
        let result_neg = marker_for_style(list_style("decimal"), -3);
        assert_eq!(result_1, Some(Marker::String("1. ".to_string())));
        assert_eq!(result_2, Some(Marker::String("2. ".to_string())));
        assert_eq!(result_zero, Some(Marker::String("0. ".to_string())));
        assert_eq!(result_neg, Some(Marker::String("-3. ".to_string())));
    }

    #[test]
    fn test_marker_for_lower_alpha() {
        let result_1 = marker_for_style(list_style("lower-alpha"), 1);
        let result_2 = marker_for_style(list_style("lower-alpha"), 2);
        let result_extended_1 = marker_for_style(list_style("lower-alpha"), 27);
        let result_extended_2 = marker_for_style(list_style("lower-alpha"), 28);
        assert_eq!(result_1, Some(Marker::String("a. ".to_string())));
        assert_eq!(result_2, Some(Marker::String("b. ".to_string())));
        assert_eq!(result_extended_1, Some(Marker::String("aa. ".to_string())));
        assert_eq!(result_extended_2, Some(Marker::String("ab. ".to_string())));
    }

    #[test]
    fn test_marker_for_upper_alpha() {
        let result_1 = marker_for_style(list_style("upper-alpha"), 1);
        let result_2 = marker_for_style(list_style("upper-alpha"), 2);
        let result_extended_1 = marker_for_style(list_style("upper-alpha"), 27);
        let result_extended_2 = marker_for_style(list_style("upper-alpha"), 28);
        assert_eq!(result_1, Some(Marker::String("A. ".to_string())));
        assert_eq!(result_2, Some(Marker::String("B. ".to_string())));
        assert_eq!(result_extended_1, Some(Marker::String("AA. ".to_string())));
        assert_eq!(result_extended_2, Some(Marker::String("AB. ".to_string())));
    }

    #[test]
    fn test_marker_for_roman_greek_and_leading_zero() {
        assert_eq!(
            marker_for_style(list_style("lower-roman"), 4),
            Some(Marker::String("iv. ".to_string()))
        );
        assert_eq!(
            marker_for_style(list_style("upper-roman"), 1994),
            Some(Marker::String("MCMXCIV. ".to_string()))
        );
        assert_eq!(
            marker_for_style(list_style("lower-greek"), 1),
            Some(Marker::String("α. ".to_string()))
        );
        assert_eq!(
            marker_for_style(list_style("decimal-leading-zero"), 7),
            Some(Marker::String("07. ".to_string()))
        );
        assert_eq!(
            marker_for_style(list_style("decimal-leading-zero"), 12),
            Some(Marker::String("12. ".to_string()))
        );
    }
}
