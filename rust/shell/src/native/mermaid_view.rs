//! GPUI rendering of parsed mermaid diagrams (see crate::mermaid). Hybrid
//! geometry: nodes/participant boxes are real divs (text layout for free),
//! edges/arrowheads/diamond/lifelines paint in a gpui::canvas underneath.
//! Community invention — upstream t3code has no mermaid support, so there is
//! no upstream visual reference; the look follows the shell's own code-block
//! chrome (muted surfaces, ink edges).

use super::*;
use crate::mermaid::{self, NodeShape};

struct Colors {
    node_fill: Hsla,
    node_border: Hsla,
    text: Hsla,
    edge: Hsla,
    surface: Hsla,
}

fn colors(dark: bool) -> Colors {
    if dark {
        Colors {
            node_fill: hsla(0.0, 0.0, 1.0, 0.05),
            node_border: hsla(0.0, 0.0, 1.0, 0.24),
            text: hsla(0.0, 0.0, 0.92, 1.0),
            edge: hsla(0.0, 0.0, 1.0, 0.45),
            surface: hsla(0.0, 0.0, 0.988, 0.027),
        }
    } else {
        Colors {
            node_fill: hsla(0.0, 0.0, 1.0, 0.85),
            node_border: hsla(0.0, 0.0, 0.0, 0.22),
            text: hsla(0.0, 0.0, 0.13, 1.0),
            edge: hsla(0.0, 0.0, 0.0, 0.42),
            surface: hsla(0.0, 0.0, 0.0, 0.03),
        }
    }
}

/// Render a mermaid source string into an element, or None when the source
/// is not a supported diagram type (caller falls back to the code block).
pub fn render_diagram(src: &str, dark: bool) -> Option<AnyElement> {
    match mermaid::parse(src) {
        mermaid::Diagram::Flowchart {
            direction_lr,
            nodes,
            edges,
        } => Some(render_flow(&nodes, &edges, direction_lr, colors(dark))),
        mermaid::Diagram::Sequence {
            participants,
            messages,
        } => Some(render_sequence(&participants, &messages, colors(dark))),
        mermaid::Diagram::Unsupported => None,
    }
}

fn frame(inner: impl IntoElement, c: &Colors, w: f32, h: f32) -> AnyElement {
    // Wide diagrams scroll horizontally inside the chat column instead of
    // overflowing it; narrow ones size to content.
    div()
        .w(px((w + 24.).min(680.)))
        .h(px(h + 16.))
        .p(px(8.))
        .bg(c.surface)
        .rounded(px(10.4))
        .border_1()
        .border_color(c.node_border.opacity(0.4))
        .overflow_hidden()
        .child(inner)
        .into_any_element()
}

fn render_flow(
    nodes: &[mermaid::FlowNode],
    edges: &[mermaid::FlowEdge],
    lr: bool,
    c: Colors,
) -> AnyElement {
    let plan = mermaid::plan_flow(nodes, edges, lr);
    let edge_color = c.edge;
    let node_fill = c.node_fill;
    let node_border = c.node_border;
    let paint_edges = plan.edges.clone();
    let paint_diamonds: Vec<(f32, f32, f32, f32)> = plan
        .nodes
        .iter()
        .filter(|(_, _, shape, ..)| *shape == NodeShape::Diamond)
        .map(|(_, _, _, cxp, cyp, w, h)| (*cxp, *cyp, *w, *h))
        .collect();
    // Edge lines + arrowheads in one canvas. Self-loops are skipped — rare in
    // agent output and the layering already ignores them.
    let canvas_el = gpui::canvas(
        move |_bounds, _w, _cx| {},
        move |bounds, _pre, window, _cx| {
            let ox: f32 = bounds.origin.x.into();
            let oy: f32 = bounds.origin.y.into();
            for (cxp, cyp, w, h) in &paint_diamonds {
                let hw = w / 2.0 + 14.0;
                let hh = h / 2.0 + 4.0;
                for fill in [true, false] {
                    let mut builder = if fill {
                        PathBuilder::fill()
                    } else {
                        PathBuilder::stroke(px(1.2))
                    };
                    builder.move_to(point(px(ox + cxp), px(oy + cyp - hh)));
                    builder.line_to(point(px(ox + cxp + hw), px(oy + cyp)));
                    builder.line_to(point(px(ox + cxp), px(oy + cyp + hh)));
                    builder.line_to(point(px(ox + cxp - hw), px(oy + cyp)));
                    builder.close();
                    if let Ok(path) = builder.build() {
                        window.paint_path(path, if fill { node_fill } else { node_border });
                    }
                }
            }
            for (x1, y1, x2, y2, _label, arrow, dotted) in &paint_edges {
                let (mut x1, mut y1, mut x2, mut y2) = (*x1, *y1, *x2, *y2);
                // Trim endpoints to node borders along the dominant axis —
                // center-to-center lines would cross node interiors.
                let dx = x2 - x1;
                let dy = y2 - y1;
                if dy.abs() >= dx.abs() {
                    let sign = dy.signum();
                    y1 += sign * (mermaid::NODE_H / 2.0);
                    y2 -= sign * (mermaid::NODE_H / 2.0);
                } else {
                    let sign = dx.signum();
                    x1 += sign * (mermaid::NODE_W / 2.0);
                    x2 -= sign * (mermaid::NODE_W / 2.0);
                }
                let mut builder = PathBuilder::stroke(px(1.2));
                builder.move_to(point(px(ox + x1), px(oy + y1)));
                if *dotted {
                    // Dashed line as manual dash segments — PathBuilder has
                    // no dash support in this gpui.
                    let len = (dx * dx + dy * dy).sqrt().max(1.0);
                    let ux = (x2 - x1) / len;
                    let uy = (y2 - y1) / len;
                    let mut t = 0.0f32;
                    let dash = 5.0f32;
                    let gap = 4.0f32;
                    builder = PathBuilder::stroke(px(1.2));
                    while t + dash < len {
                        builder.move_to(point(px(ox + x1 + ux * t), px(oy + y1 + uy * t)));
                        builder.line_to(point(
                            px(ox + x1 + ux * (t + dash)),
                            px(oy + y1 + uy * (t + dash)),
                        ));
                        t += dash + gap;
                    }
                } else {
                    builder.line_to(point(px(ox + x2), px(oy + y2)));
                }
                if let Ok(path) = builder.build() {
                    window.paint_path(path, edge_color);
                }
                if *arrow {
                    let ddx = x2 - x1;
                    let ddy = y2 - y1;
                    let len = (ddx * ddx + ddy * ddy).sqrt().max(1.0);
                    let ux = ddx / len;
                    let uy = ddy / len;
                    let sz = 7.0f32;
                    let bx = x2 - ux * sz;
                    let by = y2 - uy * sz;
                    let pxn = -uy * sz * 0.45;
                    let pyn = ux * sz * 0.45;
                    let mut head = PathBuilder::fill();
                    head.move_to(point(px(ox + x2), px(oy + y2)));
                    head.line_to(point(px(ox + bx + pxn), px(oy + by + pyn)));
                    head.line_to(point(px(ox + bx - pxn), px(oy + by - pyn)));
                    head.close();
                    if let Ok(path) = head.build() {
                        window.paint_path(path, edge_color);
                    }
                }
            }
        },
    )
    .w(px(plan.width))
    .h(px(plan.height))
    .absolute()
    .inset_0();

    // Node divs + edge labels positioned absolutely over the canvas.
    let mut overlay = div().w(px(plan.width)).h(px(plan.height)).relative();
    for (id, label, shape, cxp, cyp, w, h) in &plan.nodes {
        let x0 = cxp - w / 2.0;
        let y0 = cyp - h / 2.0;
        let mut node_div = div()
            .absolute()
            .left(px(x0))
            .top(px(y0))
            .w(px(*w))
            .h(px(*h))
            .flex()
            .items_center()
            .justify_center()
            .text_size(px(12.))
            .text_color(c.text)
            .overflow_hidden()
            .child(label.clone());
        node_div = match shape {
            NodeShape::Diamond => node_div, // shape paints in canvas below
            NodeShape::Circle | NodeShape::Round | NodeShape::Stadium => node_div
                .bg(c.node_fill)
                .border_1()
                .border_color(c.node_border)
                .rounded(px(h / 2.0)),
            NodeShape::Box => node_div
                .bg(c.node_fill)
                .border_1()
                .border_color(c.node_border)
                .rounded(px(5.)),
        };
        overlay = overlay.child(node_div);
        let _ = id;
    }
    // Edge labels at edge midpoints with a surface chip behind them.
    for (x1, y1, x2, y2, label, _arrow, _dotted) in &plan.edges {
        if label.is_empty() {
            continue;
        }
        // Offset perpendicular to the edge direction so the chip floats
        // beside the line instead of sitting on it.
        let dx = x2 - x1;
        let dy = y2 - y1;
        let len = (dx * dx + dy * dy).sqrt().max(1.0);
        let nx = -dy / len;
        let ny = dx / len;
        let off = 14.0f32;
        let mx = (x1 + x2) / 2.0 + nx * off;
        let my = (y1 + y2) / 2.0 + ny * off;
        overlay = overlay.child(
            div()
                .absolute()
                .left(px(mx - 40.))
                .top(px(my - 9.))
                .w(px(80.))
                .flex()
                .justify_center()
                .text_size(px(10.5))
                .text_color(c.text.opacity(0.85))
                .bg(c.surface)
                .border_1()
                .border_color(c.node_border.opacity(0.5))
                .rounded(px(4.))
                .child(label.clone()),
        );
    }

    let inner = div()
        .relative()
        .w(px(plan.width))
        .h(px(plan.height))
        .child(canvas_el)
        .child(overlay);
    frame(inner, &c, plan.width, plan.height)
}

fn render_sequence(
    participants: &[String],
    messages: &[mermaid::SeqMessage],
    c: Colors,
) -> AnyElement {
    let plan = mermaid::plan_sequence(participants, messages);
    let edge_color = c.edge;
    let paint_edges = plan.edges.clone();
    let paint_lifelines = plan.lifelines.clone();
    let lifeline_color = c.edge.opacity(0.35);
    let canvas_el = gpui::canvas(
        move |_bounds, _w, _cx| {},
        move |bounds, _pre, window, _cx| {
            let ox: f32 = bounds.origin.x.into();
            let oy: f32 = bounds.origin.y.into();
            // Lifelines as manual dashes.
            for (x, y1, y2) in &paint_lifelines {
                let mut builder = PathBuilder::stroke(px(1.0));
                let mut t = *y1;
                while t < *y2 {
                    builder.move_to(point(px(ox + x), px(oy + t)));
                    let seg_end = (t + 5.0).min(*y2);
                    builder.line_to(point(px(ox + x), px(oy + seg_end)));
                    t += 9.0;
                }
                if let Ok(path) = builder.build() {
                    window.paint_path(path, lifeline_color);
                }
            }
            for (x1, y1, x2, y2, _label, arrow, dotted) in &paint_edges {
                let mut builder = PathBuilder::stroke(px(1.3));
                if *dotted {
                    let len = (x2 - x1).abs().max(1.0);
                    let ux = if x2 >= x1 { 1.0f32 } else { -1.0 };
                    let mut t = 0.0f32;
                    while t < len {
                        builder.move_to(point(px(ox + x1 + ux * t), px(oy + y1)));
                        let seg = (t + 5.0).min(len);
                        builder.line_to(point(px(ox + x1 + ux * seg), px(oy + y2)));
                        t += 9.0;
                    }
                } else {
                    builder.move_to(point(px(ox + x1), px(oy + y1)));
                    builder.line_to(point(px(ox + x2), px(oy + y2)));
                }
                if let Ok(path) = builder.build() {
                    window.paint_path(path, edge_color);
                }
                if *arrow {
                    // Horizontal arrowhead.
                    let dir = if x2 >= x1 { 1.0f32 } else { -1.0 };
                    let sz = 7.0f32;
                    let mut head = PathBuilder::fill();
                    head.move_to(point(px(ox + x2), px(oy + y2)));
                    head.line_to(point(px(ox + x2 - dir * sz), px(oy + y2 - sz * 0.45)));
                    head.line_to(point(px(ox + x2 - dir * sz), px(oy + y2 + sz * 0.45)));
                    head.close();
                    if let Ok(path) = head.build() {
                        window.paint_path(path, edge_color);
                    }
                }
            }
        },
    )
    .w(px(plan.width))
    .h(px(plan.height))
    .absolute()
    .inset_0();

    let mut overlay = div().w(px(plan.width)).h(px(plan.height)).relative();
    for (label, cxp, cyp, w, h) in &plan.participant_boxes {
        overlay = overlay.child(
            div()
                .absolute()
                .left(px(cxp - w / 2.0))
                .top(px(cyp - h / 2.0))
                .w(px(*w))
                .h(px(*h))
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(12.))
                .text_color(c.text)
                .bg(c.node_fill)
                .border_1()
                .border_color(c.node_border)
                .rounded(px(5.))
                .overflow_hidden()
                .child(label.clone()),
        );
    }
    for (x1, y1, x2, _y2, label, _arrow, _dotted) in &plan.edges {
        if label.is_empty() {
            continue;
        }
        let mx = (x1 + x2) / 2.0;
        overlay = overlay.child(
            div()
                .absolute()
                .left(px(mx - 70.))
                .top(px(y1 - 20.))
                .w(px(140.))
                .flex()
                .justify_center()
                .text_size(px(10.5))
                .text_color(c.text.opacity(0.85))
                .bg(c.surface)
                .border_1()
                .border_color(c.node_border.opacity(0.5))
                .rounded(px(4.))
                .overflow_hidden()
                .child(label.clone()),
        );
    }

    let inner = div()
        .relative()
        .w(px(plan.width))
        .h(px(plan.height))
        .child(canvas_el)
        .child(overlay);
    frame(inner, &c, plan.width, plan.height)
}
