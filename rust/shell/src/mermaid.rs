//! Native mermaid diagram rendering (community feature; upstream t3code has
//! no mermaid support). v1 scope: flowcharts (`graph`/`flowchart` TD/LR) and
//! sequence diagrams — the two dominant types in agent output. Anything else
//! falls back to the plain code block at the call site.
//!
//! Parsing is line-oriented and deliberately forgiving: a line that does not
//! parse is skipped rather than failing the whole diagram, mirroring how
//! mermaid itself recovers. Layout is a layered digraph layout (longest-path
//! layering, barycenter crossing reduction) for flowcharts and the standard
//! lifeline layout for sequence diagrams.

#[derive(Debug, Clone, PartialEq)]
pub enum Diagram {
    Flowchart {
        direction_lr: bool,
        nodes: Vec<FlowNode>,
        edges: Vec<FlowEdge>,
    },
    Sequence {
        participants: Vec<String>,
        messages: Vec<SeqMessage>,
    },
    Unsupported,
}

#[derive(Debug, Clone, PartialEq)]
pub struct FlowNode {
    pub id: String,
    pub label: String,
    pub shape: NodeShape,
}

#[derive(Debug, Clone, PartialEq)]
pub enum NodeShape {
    Box,
    Round,
    Diamond,
    Circle,
    Stadium,
}

#[derive(Debug, Clone, PartialEq)]
pub struct FlowEdge {
    pub from: String,
    pub to: String,
    pub label: String,
    pub arrow: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SeqMessage {
    pub from: String,
    pub to: String,
    pub label: String,
    pub dotted: bool,
    pub self_message: bool,
}

/// Parse mermaid source into a diagram. Never fails: unrecognized content
/// yields Unsupported or a partial diagram.
pub fn parse(src: &str) -> Diagram {
    let mut lines = src
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with("%%"))
        .peekable();
    let Some(first) = lines.peek().copied() else {
        return Diagram::Unsupported;
    };
    let head = first.to_ascii_lowercase();
    if head.starts_with("graph") || head.starts_with("flowchart") {
        let dir = head
            .split_whitespace()
            .nth(1)
            .unwrap_or("TD")
            .trim_end_matches(|c: char| !c.is_ascii_alphabetic())
            .to_ascii_uppercase();
        let direction_lr = dir == "LR" || dir == "RL";
        parse_flowchart(lines, direction_lr)
    } else if head.starts_with("sequencediagram") || head.starts_with("sequence") {
        parse_sequence(lines)
    } else {
        Diagram::Unsupported
    }
}

/// Extract the node id + optional inline definition from a token like
/// `A[label]`, `B(round)`, `C{diamond}`, `D((circle))`, `E([stadium])` or
/// bare `A`. Returns (id, optional definition).
fn parse_node_token(tok: &str) -> (String, Option<FlowNode>) {
    let tok = tok.trim();
    let id_end = tok
        .find(|c: char| ['[', '(', '{'].contains(&c))
        .unwrap_or(tok.len());
    let id = tok[..id_end].trim().to_string();
    if id.is_empty() {
        return (id, None);
    }
    let rest = tok[id_end..].trim().to_string();
    if rest.is_empty() {
        return (id, None);
    }
    let (shape, label) = if rest.starts_with("((") && rest.ends_with("))") {
        (NodeShape::Circle, rest[2..rest.len() - 2].to_string())
    } else if rest.starts_with("([") && rest.ends_with("])") {
        (NodeShape::Stadium, rest[2..rest.len() - 2].to_string())
    } else if rest.starts_with('[') && rest.ends_with(']') {
        (NodeShape::Box, rest[1..rest.len() - 1].to_string())
    } else if rest.starts_with('(') && rest.ends_with(')') {
        (NodeShape::Round, rest[1..rest.len() - 1].to_string())
    } else if rest.starts_with('{') && rest.ends_with('}') {
        (NodeShape::Diamond, rest[1..rest.len() - 1].to_string())
    } else {
        return (id, None);
    };
    let label = label
        .trim()
        .trim_matches('"')
        .trim_matches('\'')
        .to_string();
    (id.clone(), Some(FlowNode { id, label, shape }))
}

fn upsert_node(nodes: &mut Vec<FlowNode>, id: &str, def: Option<FlowNode>) {
    if id.is_empty() {
        return;
    }
    if let Some(def) = def {
        if let Some(existing) = nodes.iter_mut().find(|n| n.id == def.id) {
            // A later explicit definition wins over the bare auto-created one.
            if existing.label.is_empty() || existing.label == existing.id {
                *existing = def;
            }
        } else {
            nodes.push(def);
        }
    } else if !nodes.iter().any(|n| n.id == id) {
        nodes.push(FlowNode {
            id: id.to_string(),
            label: id.to_string(),
            shape: NodeShape::Box,
        });
    }
}

fn parse_flowchart<'a>(lines: impl Iterator<Item = &'a str>, direction_lr: bool) -> Diagram {
    let mut nodes: Vec<FlowNode> = Vec::new();
    let mut edges: Vec<FlowEdge> = Vec::new();
    for line in lines.skip(1) {
        let line = line.trim_end_matches(';').trim();
        if line.is_empty()
            || line.starts_with("subgraph")
            || line == "end"
            || line.starts_with("style ")
            || line.starts_with("class ")
            || line.starts_with("linkStyle")
            || line.starts_with("classDef")
        {
            continue;
        }
        // Edge forms: A --> B, A -- label --> B, A -->|label| B, A --- B,
        // A -.-> B, A ==> B. Chains A --> B --> C split into pairs.
        let mut rest = line;
        let mut chain: Vec<(String, Option<FlowNode>)> = Vec::new();
        let mut links: Vec<(String, bool)> = Vec::new(); // (edge label, arrow)
        loop {
            // Find the next connector.
            let connectors = ["-->", "---", "-.->", "==>", "-.-", "==="];
            let mut best: Option<(usize, usize, &str)> = None; // (pos, len, conn)
            for conn in connectors {
                if let Some(pos) = rest.find(conn) {
                    if best.map(|(bp, _, _)| pos < bp).unwrap_or(true) {
                        best = Some((pos, conn.len(), conn));
                    }
                }
            }
            let Some((pos, len, conn)) = best else {
                break;
            };
            // Label forms before the arrow: `-- label -->` splits as two
            // connectors in naive scanning; handle `--x-->` style below.
            let left = rest[..pos].trim();
            // Link label inline: `A -->|label| B` — the label rides after the
            // arrow instead.
            let after = &rest[pos + len..];
            let (label, after) = if let Some(stripped) = after.strip_prefix('|') {
                if let Some(end) = stripped.find('|') {
                    (stripped[..end].trim().to_string(), &stripped[end + 1..])
                } else {
                    (String::new(), after)
                }
            } else {
                (String::new(), after)
            };
            // The token before this connector is a chain node — but only
            // the first time around; on later iterations it is the target of
            // the previous connector and was pushed when that one was read.
            if chain.is_empty() {
                chain.push(parse_node_token(left));
            } else {
                // `left` is the intermediate node sitting between the
                // previous connector and this one.
                let tok = parse_node_token(left);
                if chain.last().map(|(id, _)| *id != tok.0).unwrap_or(true) {
                    chain.push(tok);
                }
            }
            links.push((label, conn == "-->" || conn == "==>" || conn == "-.->"));
            rest = after;
            // The next iteration starts from the node after this connector;
            // if no further connector exists this is the final node.
            if !connectors.iter().any(|c| rest.find(c).is_some()) {
                chain.push(parse_node_token(rest.trim()));
                break;
            }
        }
        if chain.len() >= 2 {
            for w in 0..chain.len() - 1 {
                let (fid, fdef) = &chain[w];
                let (tid, tdef) = &chain[w + 1];
                upsert_node(&mut nodes, fid, fdef.clone());
                upsert_node(&mut nodes, tid, tdef.clone());
                let (label, arrow) = links.get(w).cloned().unwrap_or_default();
                if !fid.is_empty() && !tid.is_empty() {
                    edges.push(FlowEdge {
                        from: fid.clone(),
                        to: tid.clone(),
                        label,
                        arrow,
                    });
                }
            }
        } else {
            // Standalone node definition line.
            let (id, def) = parse_node_token(line);
            upsert_node(&mut nodes, &id, def);
        }
    }
    if nodes.is_empty() {
        return Diagram::Unsupported;
    }
    Diagram::Flowchart {
        direction_lr,
        nodes,
        edges,
    }
}

fn parse_sequence<'a>(lines: impl Iterator<Item = &'a str>) -> Diagram {
    let mut participants: Vec<String> = Vec::new();
    let mut messages: Vec<SeqMessage> = Vec::new();
    let mut first = true;
    for line in lines {
        let line = line.trim_end_matches(';').trim();
        if first {
            first = false;
            continue;
        }
        if line.is_empty()
            || line.starts_with("note")
            || line.starts_with("loop")
            || line.starts_with("alt")
            || line.starts_with("else")
            || line.starts_with("opt")
            || line == "end"
            || line.starts_with("autonumber")
        {
            continue;
        }
        if let Some(rest) = line.strip_prefix("participant ") {
            // `participant X as Label` or bare `participant X`.
            let name = if let Some((id, alias)) = rest.split_once(" as ") {
                let _ = id;
                alias.trim().to_string()
            } else {
                rest.trim().to_string()
            };
            if !name.is_empty() && !participants.contains(&name) {
                participants.push(name);
            }
            continue;
        }
        // Message: `A->>B: label`, `A-->>B: label`, `A->B: label`.
        let arrow_pos = ["-->>", "->>", "->", "-->"]
            .iter()
            .filter_map(|a| line.find(a).map(|p| (p, *a)))
            .min_by_key(|(p, _)| *p);
        let Some((pos, arrow)) = arrow_pos else {
            continue;
        };
        let from = line[..pos].trim().to_string();
        let after = &line[pos + arrow.len()..];
        let (to, label) = match after.split_once(':') {
            Some((t, l)) => (t.trim().to_string(), l.trim().to_string()),
            None => (after.trim().to_string(), String::new()),
        };
        if from.is_empty() || to.is_empty() {
            continue;
        }
        for p in [&from, &to] {
            if !participants.contains(p) {
                participants.push(p.clone());
            }
        }
        let self_message = from == to;
        messages.push(SeqMessage {
            dotted: arrow.starts_with("--"),
            from,
            to,
            label,
            self_message,
        });
    }
    if participants.is_empty() || messages.is_empty() {
        return Diagram::Unsupported;
    }
    Diagram::Sequence {
        participants,
        messages,
    }
}

// ---------------------------------------------------------------------------
// Layout
// ---------------------------------------------------------------------------

pub const NODE_W: f32 = 150.0;
pub const NODE_H: f32 = 44.0;
pub const LAYER_GAP: f32 = 70.0;
pub const NODE_GAP: f32 = 28.0;

pub struct FlowLayout {
    pub positions: Vec<(String, f32, f32, f32, f32)>, // id, cx, cy, w, h
    pub edges: Vec<FlowEdge>,
    pub width: f32,
    pub height: f32,
    pub direction_lr: bool,
}

/// Longest-path layering + barycenter ordering. Cycles are broken by
/// ignoring back edges discovered in DFS order.
pub fn layout_flowchart(nodes: &[FlowNode], edges: &[FlowEdge], lr: bool) -> FlowLayout {
    let ids: Vec<&str> = nodes.iter().map(|n| n.id.as_str()).collect();
    let idx_of = |id: &str| ids.iter().position(|i| *i == id);
    // Longest-path layer assignment over the DAG view.
    let mut layer = vec![0usize; nodes.len()];
    let mut order: Vec<usize> = (0..nodes.len()).collect();
    // Process in rough topo order: iterate a few times since small graphs
    // settle fast.
    for _ in 0..nodes.len().max(1) * 4 {
        let mut changed = false;
        for e in edges {
            if let (Some(f), Some(t)) = (idx_of(&e.from), idx_of(&e.to)) {
                if layer[t] <= layer[f] {
                    let nl = layer[f] + 1;
                    if nl <= nodes.len() {
                        layer[t] = nl;
                        changed = true;
                    }
                }
            }
        }
        if !changed {
            break;
        }
    }
    // Break cycles: cap layers and group.
    let max_layer = layer.iter().copied().max().unwrap_or(0);
    let mut layers: Vec<Vec<usize>> = vec![Vec::new(); max_layer + 1];
    for (i, l) in layer.iter().enumerate() {
        layers[*l].push(i);
    }
    // Barycenter ordering, two sweeps.
    for _ in 0..2 {
        // Down sweep: order each layer by average position of parents.
        for l in 1..layers.len() {
            let prev_pos: std::collections::HashMap<usize, usize> = layers[l - 1]
                .iter()
                .enumerate()
                .map(|(p, i)| (*i, p))
                .collect();
            layers[l].sort_by_key(|n| {
                let mut sum = 0usize;
                let mut cnt = 0usize;
                for e in edges {
                    if let (Some(f), Some(t)) = (idx_of(&e.from), idx_of(&e.to)) {
                        if t == *n {
                            if let Some(p) = prev_pos.get(&f) {
                                sum += p;
                                cnt += 1;
                            }
                        }
                    }
                }
                if cnt == 0 {
                    999usize
                } else {
                    sum * 100 / cnt
                }
            });
        }
    }
    // Assign coordinates. `lr` = layers flow left-to-right.
    let mut positions: Vec<(String, f32, f32, f32, f32)> = Vec::new();
    let mut max_cross = 0f32;
    for vec in &layers {
        max_cross = max_cross.max(vec.len() as f32 * (NODE_W + NODE_GAP));
    }
    for (l, vec) in layers.iter().enumerate() {
        let layer_span = vec.len() as f32 * (NODE_W + NODE_GAP) - NODE_GAP;
        let offset = (max_cross - layer_span - NODE_GAP) / 2.0 + NODE_W / 2.0;
        for (p, n) in vec.iter().enumerate() {
            let along = l as f32 * (NODE_H + LAYER_GAP) + NODE_H / 2.0 + 12.0;
            let cross = offset + p as f32 * (NODE_W + NODE_GAP);
            let (cx, cy) = if lr {
                (along * (NODE_W / NODE_H) + 20.0, cross + 12.0)
            } else {
                (cross + 12.0, along + 4.0)
            };
            positions.push((ids[*n].to_string(), cx, cy, NODE_W, NODE_H));
        }
    }
    let (width, height) = if lr {
        let w = (max_layer + 1) as f32 * (NODE_W + LAYER_GAP) + 60.0;
        (w.max(max_cross + 40.0), max_cross * 0.75 + 60.0)
    } else {
        (
            max_cross + 40.0,
            (max_layer + 1) as f32 * (NODE_H + LAYER_GAP) + 40.0,
        )
    };
    order.clear();
    FlowLayout {
        positions,
        edges: edges.to_vec(),
        width,
        height,
        direction_lr: lr,
    }
}

pub struct SeqLayout {
    pub participants: Vec<(String, f32)>, // label, cx
    pub messages: Vec<SeqMessage>,
    pub top: f32,
    pub row_h: f32,
    pub width: f32,
    pub height: f32,
}

pub fn layout_sequence(participants: &[String], messages: &[SeqMessage]) -> SeqLayout {
    let row_h = 52.0f32;
    let col_w = 160.0f32;
    let width = participants.len().max(1) as f32 * col_w + 40.0;
    let xs: Vec<(String, f32)> = participants
        .iter()
        .enumerate()
        .map(|(i, p)| (p.clone(), 20.0 + i as f32 * col_w + col_w / 2.0))
        .collect();
    let height = 60.0 + messages.len() as f32 * row_h + 24.0;
    SeqLayout {
        participants: xs,
        messages: messages.to_vec(),
        top: 56.0,
        row_h,
        width,
        height,
    }
}

/// Pre-computed paint plan: coordinates resolved, no gpui types so the model
/// stays unit-testable. The view layer (native/mermaid_view.rs) consumes it.
#[derive(Clone)]
pub struct PaintPlan {
    pub kind: &'static str, // "flow" | "seq"
    pub nodes: Vec<(String, String, NodeShape, f32, f32, f32, f32)>, // id,label,shape,cx,cy,w,h
    pub edges: Vec<(f32, f32, f32, f32, String, bool, bool)>, // x1,y1,x2,y2,label,arrow,dotted
    pub lifelines: Vec<(f32, f32, f32)>, // x, y1, y2
    pub participant_boxes: Vec<(String, f32, f32, f32, f32)>, // label,cx,cy,w,h
    pub width: f32,
    pub height: f32,
}

pub fn plan_flow(nodes: &[FlowNode], edges: &[FlowEdge], lr: bool) -> PaintPlan {
    let layout = layout_flowchart(nodes, edges, lr);
    let mut plan_nodes = Vec::new();
    for (id, cx, cy, w, h) in &layout.positions {
        let node = nodes.iter().find(|n| n.id == *id);
        let (label, shape) = node
            .map(|n| (n.label.clone(), n.shape.clone()))
            .unwrap_or_else(|| (id.clone(), NodeShape::Box));
        plan_nodes.push((id.clone(), label, shape, *cx, *cy, *w, *h));
    }
    let center = |id: &str| -> Option<(f32, f32)> {
        layout
            .positions
            .iter()
            .find(|(i, ..)| i == id)
            .map(|(_, cx, cy, ..)| (*cx, *cy))
    };
    let mut plan_edges = Vec::new();
    for e in &layout.edges {
        if let (Some((x1, y1)), Some((x2, y2))) = (center(&e.from), center(&e.to)) {
            plan_edges.push((x1, y1, x2, y2, e.label.clone(), e.arrow, false));
        }
    }
    PaintPlan {
        kind: "flow",
        nodes: plan_nodes,
        edges: plan_edges,
        lifelines: Vec::new(),
        participant_boxes: Vec::new(),
        width: layout.width,
        height: layout.height,
    }
}

pub fn plan_sequence(participants: &[String], messages: &[SeqMessage]) -> PaintPlan {
    let layout = layout_sequence(participants, messages);
    let x_of = |name: &str| -> f32 {
        layout
            .participants
            .iter()
            .find(|(p, _)| p == name)
            .map(|(_, x)| *x)
            .unwrap_or(20.0)
    };
    let mut plan_edges = Vec::new();
    let mut lifelines = Vec::new();
    let bottom = layout.height - 12.0;
    for (_, x) in &layout.participants {
        lifelines.push((*x, layout.top, bottom));
    }
    for (i, m) in layout.messages.iter().enumerate() {
        let y = layout.top + 20.0 + i as f32 * layout.row_h;
        if m.self_message {
            let x = x_of(&m.from);
            plan_edges.push((x, y, x + 44.0, y, m.label.clone(), true, m.dotted));
        } else {
            plan_edges.push((
                x_of(&m.from),
                y,
                x_of(&m.to),
                y,
                m.label.clone(),
                true,
                m.dotted,
            ));
        }
    }
    let participant_boxes = layout
        .participants
        .iter()
        .map(|(p, x)| (p.clone(), *x, 28.0f32, 130.0f32, 34.0f32))
        .collect();
    PaintPlan {
        kind: "seq",
        nodes: Vec::new(),
        edges: plan_edges,
        lifelines,
        participant_boxes,
        width: layout.width,
        height: layout.height,
    }
}

/// Split markdown into alternating segments: markdown / mermaid-source.
/// Used by the transcript to interleave TextView and diagram elements.
pub fn split_mermaid_blocks(markdown: &str) -> Vec<(bool, String)> {
    let mut out: Vec<(bool, String)> = Vec::new();
    let mut buf = String::new();
    let mut in_fence = false;
    let mut is_mermaid = false;
    let mut fence_buf = String::new();
    for line in markdown.lines() {
        let trimmed = line.trim_start();
        if !in_fence && (trimmed.starts_with("```mermaid") || trimmed.starts_with("````mermaid")) {
            if !buf.trim().is_empty() {
                out.push((false, std::mem::take(&mut buf)));
            }
            buf.clear();
            in_fence = true;
            is_mermaid = true;
            fence_buf.clear();
            continue;
        }
        if !in_fence && trimmed.starts_with("```") && !trimmed.starts_with("```mermaid") {
            // A regular code fence: copy verbatim into markdown buffer
            // (nested fences inside it are the same length or longer in
            // practice; single-pass is fine because we only care about
            // mermaid extraction).
        }
        if in_fence && trimmed.starts_with("```") {
            in_fence = false;
            if is_mermaid {
                out.push((true, std::mem::take(&mut fence_buf)));
            } else {
                buf.push_str(&fence_buf);
            }
            is_mermaid = false;
            fence_buf.clear();
            continue;
        }
        if in_fence {
            fence_buf.push_str(line);
            fence_buf.push('\n');
        } else {
            buf.push_str(line);
            buf.push('\n');
        }
    }
    if in_fence && is_mermaid && !fence_buf.trim().is_empty() {
        // Unterminated fence still renders as a diagram (streaming tail).
        out.push((true, fence_buf));
    } else if !buf.trim().is_empty() {
        out.push((false, buf));
    }
    if out.is_empty() {
        out.push((false, markdown.to_string()));
    }
    out
}

/// Strip mermaid fences from markdown, returning the cleaned markdown plus
/// the diagram sources in document order. Used by the transcript, which
/// renders diagrams as native elements after the text. Non-mermaid fences
/// stay untouched inside the markdown.
pub fn extract_mermaid(markdown: &str) -> (String, Vec<String>) {
    let segments = split_mermaid_blocks(markdown);
    let mut md = String::new();
    let mut diagrams = Vec::new();
    for (is_mermaid, seg) in segments {
        if is_mermaid {
            diagrams.push(seg);
        } else {
            md.push_str(&seg);
        }
    }
    (md, diagrams)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_simple_flowchart() {
        let d =
            parse("graph TD\n  A[Start] --> B{Decide}\n  B -->|yes| C[Done]\n  B -->|no| D[Stop]");
        let Diagram::Flowchart { nodes, edges, .. } = d else {
            panic!("expected flowchart, got {:?}", d);
        };
        assert_eq!(nodes.len(), 4);
        assert_eq!(edges.len(), 3);
        assert_eq!(edges[0].from, "A");
        assert_eq!(edges[0].to, "B");
        assert_eq!(edges[1].label, "yes");
        assert!(nodes.iter().any(|n| n.shape == NodeShape::Diamond));
    }

    #[test]
    fn parses_chained_flowchart() {
        let d = parse("flowchart LR\n  A --> B --> C");
        let Diagram::Flowchart {
            edges,
            direction_lr,
            ..
        } = d
        else {
            panic!("expected flowchart");
        };
        assert!(direction_lr);
        assert_eq!(edges.len(), 2);
    }

    #[test]
    fn parses_sequence() {
        let d = parse("sequenceDiagram\n  Alice->>Bob: hello\n  Bob-->>Alice: hi");
        let Diagram::Sequence {
            participants,
            messages,
        } = d
        else {
            panic!("expected sequence, got {:?}", d);
        };
        assert_eq!(participants, vec!["Alice", "Bob"]);
        assert_eq!(messages.len(), 2);
        assert!(messages[1].dotted);
    }

    #[test]
    fn unsupported_for_unknown() {
        assert_eq!(parse("pie\n  \"a\": 1"), Diagram::Unsupported);
    }

    #[test]
    fn splits_mermaid_blocks() {
        let md = "before\n```mermaid\ngraph TD\n  A-->B\n```\nafter\n";
        let segs = split_mermaid_blocks(md);
        assert_eq!(segs.len(), 3);
        assert!(!segs[0].0);
        assert!(segs[1].0);
        assert!(!segs[2].0);
    }

    #[test]
    fn layout_has_no_overlap_in_layers() {
        let d = parse("graph TD\n  A-->B\n  A-->C\n  B-->D\n  C-->D");
        let Diagram::Flowchart { nodes, edges, .. } = d else {
            panic!();
        };
        let layout = layout_flowchart(&nodes, &edges, false);
        // Distinct nodes in the same layer must not share a position.
        let mut seen = std::collections::HashSet::new();
        for (_, cx, cy, ..) in &layout.positions {
            assert!(
                seen.insert((*cx as i32, *cy as i32)),
                "overlap at {cx},{cy}"
            );
        }
    }
}
