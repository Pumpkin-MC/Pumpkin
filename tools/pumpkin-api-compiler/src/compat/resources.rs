//! Validate explicit input changes before comparing the rest of the signature.
use super::{
    Rules,
    schema::{Schema, Signature},
    types::Shape,
};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};
use wit_parser::FunctionKind;

#[derive(Clone, Debug, Serialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ResourceInput {
    Project(String),
    Take,
}

type Adjusted = (Signature, BTreeMap<usize, ResourceInput>);

pub(super) fn parameters(
    old: &Schema,
    new: &Schema,
    rules: &Rules,
    services: &super::services::Services,
    issues: &mut BTreeSet<String>,
) -> BTreeMap<String, Adjusted> {
    let mut adjusted = BTreeMap::new();
    let keys = rules
        .parameter_renames
        .keys()
        .chain(rules.resource_projections.keys())
        .chain(&rules.take_inputs)
        .collect::<BTreeSet<_>>();
    for key in keys {
        let Some((path, name)) = key.rsplit_once('/') else {
            issues.insert(format!("{key}: expected operation/parameter"));
            continue;
        };
        let service = services.methods.get(path);
        let target = rules
            .renames
            .get(path)
            .or_else(|| rules.discard_status.get(path))
            .or_else(|| service.map(|m| &m.target))
            .map_or(path, String::as_str);
        let (Some(sig), Some(next)) = (old.operations.get(path), new.operations.get(target)) else {
            issues.insert(format!("{key}: unknown source or target operation"));
            continue;
        };
        let sig = service.map_or(sig, |m| &m.signature);
        let Some(index) = sig.params.iter().position(|p| p.0 == name) else {
            issues.insert(format!("{key}: unknown historical parameter"));
            continue;
        };
        let Some(current_index) = index.checked_sub(usize::from(service.is_some())) else {
            issues.insert(format!("{key}: cannot replace a service receiver"));
            continue;
        };
        let Some((label, to)) = next.params.get(current_index) else {
            issues.insert(format!("{key}: missing target parameter"));
            continue;
        };
        let (changed, inputs) = adjusted
            .entry(path.to_owned())
            .or_insert_with(|| (sig.clone(), BTreeMap::new()));
        let (param, from) = &mut changed.params[index];
        if let Some(rename) = rules.parameter_renames.get(key) {
            if rename != label || rename == param || (index == 0 && sig.moves_receiver(next)) {
                issues.insert(format!(
                    "{key}: invalid or redundant parameter rename to {rename}"
                ));
            }
            param.clone_from(rename);
        }
        let input = if let Some(projection) = rules.resource_projections.get(key) {
            if rules.take_inputs.contains(key) || !valid_projection(old, new, from, to, projection)
            {
                issues.insert(format!("{key}: {projection} must project the exact borrowed input to an owned target synchronously"));
                continue;
            }
            if index == 0
                && matches!(
                    sig.kind,
                    FunctionKind::Method(_) | FunctionKind::AsyncMethod(_)
                )
                && matches!(
                    next.kind,
                    FunctionKind::Method(_) | FunctionKind::AsyncMethod(_)
                )
            {
                changed.resource.clone_from(&next.resource);
            }
            ResourceInput::Project(projection.clone())
        } else if rules.take_inputs.contains(key) {
            let (a, b) = match (old.shapes.get(from), new.shapes.get(to)) {
                (Some(Shape::Option(None, a)), Some(Shape::Option(None, b))) => (a, b),
                _ => (&*from, to),
            };
            if !matches!((old.resources.get(a), new.resources.get(b)), (Some((left,true)),Some((right,false))) if left==right)
            {
                issues.insert(format!("{key}: take_inputs requires own<T> to borrow<T> with identical resource and optionality"));
                continue;
            }
            ResourceInput::Take
        } else {
            continue;
        };
        if sig.kind.is_async() != next.kind.is_async() {
            issues.insert(format!(
                "{key}: resource conversion cannot change execution kind"
            ));
            continue;
        }
        from.clone_from(to);
        inputs.insert(current_index, input);
    }
    adjusted
}

fn valid_projection(old: &Schema, new: &Schema, from: &str, to: &str, path: &str) -> bool {
    let Some(op) = new.operations.get(path) else {
        return false;
    };
    !op.callback
        && matches!(
            op.kind,
            FunctionKind::Freestanding | FunctionKind::Method(_)
        )
        && matches!(op.params.as_slice(), [(_,ty)] if ty==from)
        && matches!(old.resources.get(from), Some((_, false)))
        && matches!((op.result.as_ref().and_then(|r|new.resources.get(r)),new.resources.get(to)),
             (Some((a,true)),Some((b,false))) if a==b)
}
