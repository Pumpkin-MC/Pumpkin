// Checked against the compiler in tests/air_change.rs.
const fn apply_previous(view: &mut View, amount: i32, cancelled: bool) {
    view.amount = amount;
    view.cancelled = cancelled;
}

const fn apply_current(view: &mut View, amount: i32, cancelled: bool, id: i32) {
    view.amount = amount;
    view.cancelled = cancelled;
    view.entity_id = id;
}
