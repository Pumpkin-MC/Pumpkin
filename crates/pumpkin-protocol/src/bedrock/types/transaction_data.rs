use crate::bedrock::types::{
    MismatchTransactionData, NormalTransactionData, ReleaseItemTransactionData,
    UseItemOnEntityTransactionData, UseItemTransactionData,
};

#[derive(Debug)]
pub enum TransactionData {
    Normal(NormalTransactionData),
    Mismatch(MismatchTransactionData),
    UseItem(UseItemTransactionData),
    UseItemOnEntity(UseItemOnEntityTransactionData),
    ReleaseItem(ReleaseItemTransactionData),
}
