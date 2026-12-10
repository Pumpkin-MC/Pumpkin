use crate::support::controlled;

#[tokio::test]
async fn cooldown_keys_and_ender_chest_replacement_follow_the_player_contract() {
    let state = controlled::exercise("player").await;
    let slots = state.ender_chest_slots.lock().expect("ender chest");
    assert_eq!(slots.len(), 81);
    for (batch, writes) in slots.as_chunks::<27>().0.iter().enumerate() {
        for (slot, &(actual_slot, has_item)) in writes.iter().enumerate() {
            assert_eq!(usize::from(actual_slot), slot);
            assert_eq!(has_item, batch == 0 && slot == 0);
        }
    }
}
