use crate::serial::{PacketRead, PacketWrite};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PacketRead, PacketWrite)]
#[repr(i16)]
pub enum MolangVersion {
    Invalid = -1,
    BeforeVersioning,
    Initial,
    FixedItemRemainingUseDurationQuery,
    ExpressionErrorMessages,
    UnexpectedOperatorErrors,
    ConditionalOperatorAssociativity,
    ComparisonAndLogicalOperatorPrecedence,
    DivideByNegativeValue,
    FixedCapeFlapAmountQuery,
    QueryBlockPropertyRenamedToState,
    DeprecateOldBlockQueryNames,
    DeprecatedSnifferAndCamelQueries,
    LeafSupportingInFirstSolidBlockBelow,
    Latest,
    // HardcodedMolang = Latest
    // NumValidVersion = 14
}
