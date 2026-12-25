use crate::pumpkin::plugin::event::{
    LoginDecision as WitLoginDecision, LoginIdentity, LoginQuery,
    LoginQueryAnswer as WitLoginQueryAnswer,
};
use pumpkin_core::plugin::events::player::{LoginDecision, LoginQueryAnswer};

impl From<LoginQueryAnswer> for WitLoginQueryAnswer {
    fn from(answer: LoginQueryAnswer) -> Self {
        Self {
            channel: answer.channel,
            data: answer.data.map(Into::into),
        }
    }
}

impl From<WitLoginQueryAnswer> for LoginQueryAnswer {
    fn from(answer: WitLoginQueryAnswer) -> Self {
        Self {
            channel: answer.channel,
            data: answer.data.map(Into::into),
        }
    }
}

impl From<LoginDecision> for WitLoginDecision {
    fn from(decision: LoginDecision) -> Self {
        match decision {
            LoginDecision::Deny => Self::Deny,
            LoginDecision::Query { channel, data } => Self::Query(LoginQuery {
                channel,
                data: data.into(),
            }),
            LoginDecision::Accept { uuid, name } => Self::Accept(LoginIdentity {
                id: uuid.into(),
                name,
            }),
        }
    }
}

impl From<WitLoginDecision> for LoginDecision {
    fn from(decision: WitLoginDecision) -> Self {
        match decision {
            WitLoginDecision::Deny => Self::Deny,
            WitLoginDecision::Query(query) => Self::Query {
                channel: query.channel,
                data: query.data.into(),
            },
            WitLoginDecision::Accept(identity) => Self::Accept {
                uuid: identity.id.into(),
                name: identity.name,
            },
        }
    }
}
