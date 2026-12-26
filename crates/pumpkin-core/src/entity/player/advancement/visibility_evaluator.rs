use super::PlayerAdvancement;
use pumpkin_data::advancement_definition::AdvancementDefinitions;
use pumpkin_util::identifier::Identifier;

const VISIBILITY_DEPTH: usize = 3;

#[derive(Clone, Copy, PartialEq, Eq)]
enum VisibilityRule {
    Show,
    Hide,
    NoChange,
}

pub fn evaluate_visibility(
    root: &Identifier,
    definitions: &AdvancementDefinitions,
    state: &mut PlayerAdvancement,
    output: &mut impl FnMut(&mut PlayerAdvancement, &Identifier, bool),
) -> bool {
    walk(root, definitions, state, &mut Vec::new(), output)
}

fn walk(
    id: &Identifier,
    definitions: &AdvancementDefinitions,
    state: &mut PlayerAdvancement,
    ancestors: &mut Vec<VisibilityRule>,
    output: &mut impl FnMut(&mut PlayerAdvancement, &Identifier, bool),
) -> bool {
    let Some(node) = definitions.nodes.get(id) else {
        return false;
    };
    let definition = &definitions.definitions[id];
    let done = state
        .progress
        .map
        .get(id)
        .is_some_and(super::AdvancementProgress::is_done);
    let rule = definition
        .display
        .as_ref()
        .map_or(VisibilityRule::Hide, |display| {
            if done {
                VisibilityRule::Show
            } else if display.hidden {
                VisibilityRule::Hide
            } else {
                VisibilityRule::NoChange
            }
        });
    ancestors.push(rule);
    let mut any_done = done;
    for child in &node.children {
        any_done |= walk(child, definitions, state, ancestors, output);
    }
    let mut visible = any_done;
    if !visible {
        for rule in ancestors.iter().rev().take(VISIBILITY_DEPTH) {
            match rule {
                VisibilityRule::Show => {
                    visible = true;
                    break;
                }
                VisibilityRule::Hide => break,
                VisibilityRule::NoChange => {}
            }
        }
    }
    ancestors.pop();
    output(state, id, visible);
    any_done
}
