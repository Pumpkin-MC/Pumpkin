use crate::registries::GameRule;
use crate::wit::pumpkin::plugin::game_rules::GameRuleValue;
use crate::wit::pumpkin::plugin::world::World;

impl World {
    /// Gets a boolean game rule value from this world. Returns `None` if the rule is an integer
    /// rule or the server has no such rule.
    pub fn get_game_rule_bool(&self, rule: impl Into<GameRule>) -> Option<bool> {
        match self.get_game_rule(rule.into().id()?) {
            GameRuleValue::Bool(v) => Some(v),
            GameRuleValue::Int(_) => None,
        }
    }

    /// Gets an integer game rule value from this world. Returns `None` if the rule is a boolean
    /// rule or the server has no such rule.
    pub fn get_game_rule_int(&self, rule: impl Into<GameRule>) -> Option<i32> {
        match self.get_game_rule(rule.into().id()?) {
            GameRuleValue::Int(v) => Some(v),
            GameRuleValue::Bool(_) => None,
        }
    }

    /// Sets a boolean game rule value for this world. Does nothing if the server has no such rule.
    pub fn set_game_rule_bool(&self, rule: impl Into<GameRule>, value: bool) {
        if let Some(rule) = rule.into().id() {
            self.set_game_rule(rule, GameRuleValue::Bool(value));
        }
    }

    /// Sets an integer game rule value for this world. Does nothing if the server has no such rule.
    pub fn set_game_rule_int(&self, rule: impl Into<GameRule>, value: i32) {
        if let Some(rule) = rule.into().id() {
            self.set_game_rule(rule, GameRuleValue::Int(value));
        }
    }
}
