//! [`Capability`] → `spec.md`, in the canonical shape the real OpenSpec
//! tool emits (task 9a-3; the write path it exists for is 9a-6, which
//! allocates a requirement ID and has to put it into the file).
//!
//! **Canonical position for the ID comment is the line immediately after
//! its `### Requirement:` heading.** The 9a-2 spike showed any other
//! position is silently mis-associated by OpenSpec's own parser, so
//! rendering normalises: whatever position an ID was read from, it is
//! written back where it belongs.
//!
//! Round-tripping is intended and tested — `parse(render(c)) == c` —
//! with one deliberate exception: prose sitting before the first
//! recognised section is not part of the model and is not preserved. A
//! stray ID comment there is still *reported* on the first parse (that
//! is what makes it fixable), it simply does not survive a re-render.

use crate::parser::{Capability, RequirementId};

pub fn render(capability: &Capability) -> String {
    let mut out = String::new();

    if let Some(title) = &capability.title {
        out.push_str("# ");
        out.push_str(title);
        out.push_str("\n\n");
    }

    if let Some(purpose) = &capability.purpose {
        out.push_str("## Purpose\n");
        out.push_str(purpose);
        out.push_str("\n\n");
    }

    if !capability.requirements.is_empty() {
        out.push_str("## Requirements\n\n");
    }

    for requirement in &capability.requirements {
        out.push_str("### Requirement: ");
        out.push_str(&requirement.name);
        out.push('\n');

        // Provisional keys are ours, not the file's: writing one back
        // would turn a "nobody has allocated an id yet" finding into a
        // permanent-looking identity.
        if let RequirementId::Stable(id) = &requirement.id {
            out.push_str("<!-- id: ");
            out.push_str(id);
            out.push_str(" -->\n");
        }

        if !requirement.text.is_empty() {
            out.push_str(&requirement.text);
            out.push('\n');
        }
        out.push('\n');

        for scenario in &requirement.scenarios {
            out.push_str("#### Scenario: ");
            out.push_str(&scenario.name);
            out.push('\n');
            if !scenario.text.is_empty() {
                out.push_str(&scenario.text);
                out.push('\n');
            }
            out.push('\n');
        }
    }

    // One trailing newline, the way every other file in a git tree ends.
    while out.ends_with("\n\n") {
        out.pop();
    }
    if !out.is_empty() && !out.ends_with('\n') {
        out.push('\n');
    }
    out
}
