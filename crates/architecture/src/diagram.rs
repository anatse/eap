//! The C4-styled diagram renderer (task 8a-6, plan §11.4's own naming:
//! "a component with internal state — synthetic-id source generation →
//! render → SVG walk → `<a>` attached from an id→element map" — not
//! "render C4 through mermaid," which understates the work). Only the
//! **first** half lives here: a pure function from a [`Model`] to a
//! mermaid `flowchart` source string plus the id→element map the
//! frontend needs for the second half (rendering via `mermaid.render`,
//! then walking the resulting SVG to attach links — `web/src/components/
//! ArchitectureDiagram.tsx`). No I/O, no mermaid dependency, no
//! frontend concern belongs here — matching this crate's own "sverka
//! stays a pure function" discipline (`ARCHITECTURE.md` §11.6, the same
//! reasoning `merge_gate::evaluate` already established).
//!
//! **§10.3/§10.4, both load-bearing, both enforced by construction here,
//! not by convention:**
//!
//! - **Synthetic node identifiers only** (§10.4). Every node is declared
//!   as `n<index>[...]` — the index a plain incrementing counter, never
//!   derived from anything in the file. An element's real `name` reaches
//!   the diagram source *only* as an escaped label, never as an
//!   identifier a later line could reference. `S-9`.
//! - **Label escaping defeats mermaid *syntax* injection, not just
//!   HTML** (§10.4). `securityLevel: "strict"` on the frontend already
//!   HTML-escapes rendered text — what it does *not* do is stop a label
//!   like `A"] --> Evil["` from closing its own quoted bracket early and
//!   smuggling a real new node/edge into the graph. [`escape_label`]
//!   replaces the one character that can terminate a quoted mermaid
//!   label (`"`) with mermaid's own `#quot;` entity, and flattens
//!   newlines (a raw one would break the single-line node/edge grammar)
//!   to a space. `S-8`.
//! - **`href`s are computed *only* from the platform-assigned synthetic
//!   id, never from any model field** (§10.3). [`node_href`] takes a
//!   node id and nothing else — structurally, there is no code path by
//!   which a binding's `repo`/`path_glob` or an element's `name` can
//!   ever become part of a link's target, so a `javascript:`/`data:`/
//!   external-URL value written into `architecture.yaml` has nothing to
//!   reach. `S-10`, `S-11`. The href is a same-page anchor keyed to the
//!   node's own id — the honest MVP for 8a's own scope (no per-element
//!   detail page exists yet to link to); a real "jump to source"
//!   destination is later work, not a silent gap (see
//!   `tasks/phase-8-context.md`'s 2026-08-25 entry).
//!
//! **`S-12` (`securityLevel: "strict"` must never be weakened) is a
//! frontend-only property this module cannot enforce or test** — `web/`
//! has no JS test runner configured today, and adding one was ruled out
//! of this task's own scope (a real, separate infra decision). Guarded
//! instead by a code comment at the one call site
//! (`ArchitectureDiagram.tsx`'s own `mermaid.initialize` call, shared
//! with `MermaidDiagram.tsx`'s existing one via `ensureInitialized` so
//! there is exactly one place this setting is ever written) — a real,
//! named gap, not an oversight.

use crate::Model;

/// One node's synthetic identifier and the real element it stands for —
/// everything the frontend needs to attach an `href` (via [`node_href`])
/// without ever touching diagram *source* text again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiagramNode {
    pub id: String,
    pub element_name: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diagram {
    pub mermaid_source: String,
    pub nodes: Vec<DiagramNode>,
}

/// mermaid's own quoted-label escape for a literal `"` — keeps the
/// character visually intact without letting it close the label's own
/// quoted bracket early. A raw newline would break the single-line
/// node/edge grammar the generated source relies on, so it's flattened
/// to a space rather than escaped to something mermaid would render.
fn escape_label(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for c in raw.chars() {
        match c {
            '"' => out.push_str("#quot;"),
            '\n' | '\r' => out.push(' '),
            other => out.push(other),
        }
    }
    out
}

/// The `href` for a rendered diagram node — computed *only* from
/// `node_id`, the platform's own synthetic identifier, so there is no
/// code path by which model content reaches a link's target. A
/// same-page anchor for now (see this module's own doc for why); the
/// frontend attaches it to the matching SVG node after `mermaid.render`.
pub fn node_href(node_id: &str) -> String {
    format!("#arch-node-{node_id}")
}

/// Renders `model` into a mermaid `flowchart` source (plan §8.13: a
/// flowchart styled as C4, not mermaid's own experimental native C4
/// syntax) plus the synthetic id→element map every node was assigned
/// from. Element order in the output follows `model.elements`' own
/// order (already DFS, parent before child — `parser::flatten_elements`'
/// own contract), so `n<i>` assignment is deterministic for a given
/// parse, not merely stable within one call.
pub fn render(model: &Model) -> Diagram {
    let mut nodes = Vec::with_capacity(model.elements.len());
    let mut source = String::from("flowchart TD\n");
    let mut id_of: std::collections::HashMap<&str, String> = std::collections::HashMap::with_capacity(model.elements.len());

    for (i, element) in model.elements.iter().enumerate() {
        let node_id = format!("n{i}");
        source.push_str(&format!("    {node_id}[\"{}\"]\n", escape_label(&element.name)));
        id_of.insert(element.name.as_str(), node_id.clone());
        nodes.push(DiagramNode { id: node_id, element_name: element.name.clone() });
    }

    for relation in &model.relations {
        // Both endpoints are validated at parse time to name a real
        // element (`ParseError::UnknownElementInRelation`), so this
        // lookup cannot miss for a `Model` this crate itself produced --
        // skip defensively rather than panic if it somehow does, the
        // same "don't crash the diagram over a fact the parser already
        // should have caught" posture the rest of this crate takes.
        let (Some(from_id), Some(to_id)) = (id_of.get(relation.from.as_str()), id_of.get(relation.to.as_str())) else {
            continue;
        };
        match &relation.kind {
            Some(kind) => source.push_str(&format!("    {from_id} -->|{}| {to_id}\n", escape_label(kind))),
            None => source.push_str(&format!("    {from_id} --> {to_id}\n")),
        }
    }

    Diagram { mermaid_source: source, nodes }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Binding, Element, ElementKind, Relation};

    fn element(name: &str, kind: ElementKind) -> Element {
        Element { stable_id: None, name: name.to_string(), kind, parent: None, bindings: vec![] }
    }

    fn model(elements: Vec<Element>, relations: Vec<Relation>) -> Model {
        Model { elements, relations, environments: vec![] }
    }

    #[test]
    fn an_element_name_containing_mermaid_syntax_does_not_alter_the_graph_structure() {
        let evil = element("A\"] --> Evil[\"", ElementKind::Component);
        let normal = element("Normal", ElementKind::Component);
        let m = model(vec![evil, normal], vec![Relation { from: "A\"] --> Evil[\"".to_string(), to: "Normal".to_string(), kind: None, protocol: None, port: None, data: None }]);
        let diagram = render(&m);

        // A real edge is always its own whole line, `    n<id> --> n<id>`
        // -- counting *lines* that match that shape (rather than a raw
        // substring count of "-->" across the whole source) is what
        // actually distinguishes a real graph edge from the same
        // characters sitting inertly inside an escaped label two lines
        // above, which this adversarial name legitimately still
        // contains post-escaping (the label text itself is untouched
        // past the `"` escape -- only what could *terminate* the label
        // early is defused, per this module's own doc).
        let edge_lines = diagram.mermaid_source.lines().filter(|l| l.trim_start().starts_with("n0 ") || l.trim_start().starts_with("n1 ")).count();
        assert_eq!(edge_lines, 1, "the adversarial name must not add a graph edge beyond the one real relation:\n{}", diagram.mermaid_source);
        assert_eq!(diagram.nodes.len(), 2, "the adversarial name must not add a phantom node");
        assert!(diagram.mermaid_source.contains("A#quot;] --> Evil[#quot;"), "the escaped label content itself is legitimate, inert text -- proving *that* is the point, not its absence:\n{}", diagram.mermaid_source);
    }

    #[test]
    fn element_names_never_appear_as_node_identifiers_in_the_generated_diagram_source() {
        let a = element("Billing", ElementKind::Container);
        let b = element("n0", ElementKind::Component); // deliberately collides with the synthetic scheme itself
        let m = model(vec![a, b], vec![Relation { from: "Billing".to_string(), to: "n0".to_string(), kind: Some("calls".to_string()), protocol: None, port: None, data: None }]);
        let diagram = render(&m);

        // Every node/edge line's own identifier must be exactly the
        // assigned synthetic id -- not the real name, even when a real
        // name happens to look like one.
        assert!(diagram.mermaid_source.contains("n0[\"Billing\"]"), "{}", diagram.mermaid_source);
        assert!(diagram.mermaid_source.contains("n1[\"n0\"]"), "the second element's own name, 'n0', must appear only as an escaped label, never reused as the identifier already assigned to the first element:\n{}", diagram.mermaid_source);
        assert!(diagram.mermaid_source.contains("n0 -->|calls| n1"), "{}", diagram.mermaid_source);
        assert_eq!(diagram.nodes, vec![
            DiagramNode { id: "n0".to_string(), element_name: "Billing".to_string() },
            DiagramNode { id: "n1".to_string(), element_name: "n0".to_string() },
        ]);
    }

    #[test]
    fn a_binding_value_can_never_become_the_href_of_a_rendered_link() {
        let mut billing = element("Billing", ElementKind::Container);
        billing.bindings = vec![Binding { repo: "https://evil.example/steal".to_string(), path_glob: Some("javascript:alert(1)".to_string()) }];
        let m = model(vec![billing], vec![]);
        let diagram = render(&m);

        let href = node_href(&diagram.nodes[0].id);
        assert!(!href.contains("evil.example"), "got {href}");
        assert!(!href.contains("javascript:"), "got {href}");
        assert_eq!(href, "#arch-node-n0", "the href must be derived purely from the synthetic id, matching every other node's own scheme");
    }

    #[test]
    fn a_javascript_scheme_in_any_model_field_is_not_rendered_as_a_link() {
        let evil = element("javascript:alert(document.cookie)", ElementKind::Component);
        let m = model(vec![evil], vec![]);
        let diagram = render(&m);

        let href = node_href(&diagram.nodes[0].id);
        assert!(!href.to_lowercase().contains("javascript:"), "got {href}");
        // The name still reaches the diagram, escaped, as a label --
        // just never as (or inside) a link target.
        assert!(diagram.mermaid_source.contains("javascript:alert(document.cookie)"), "the label itself is legitimate content, just never a link target");
    }

    #[test]
    fn a_quote_in_a_label_is_escaped_not_left_to_break_the_bracket() {
        let el = element("Say \"hi\"", ElementKind::Component);
        let m = model(vec![el], vec![]);
        let diagram = render(&m);
        assert!(diagram.mermaid_source.contains("n0[\"Say #quot;hi#quot;\"]"), "{}", diagram.mermaid_source);
        assert!(!diagram.mermaid_source.contains("Say \"hi\""), "an unescaped quote must never reach the generated source");
    }

    #[test]
    fn node_ids_are_assigned_in_the_models_own_element_order() {
        let m = model(vec![element("First", ElementKind::System), element("Second", ElementKind::System)], vec![]);
        let diagram = render(&m);
        assert_eq!(diagram.nodes[0].id, "n0");
        assert_eq!(diagram.nodes[1].id, "n1");
    }
}
