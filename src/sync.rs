//! Bounded original-item wire types; peer transport lives in mesh.
pub mod protocol {
    //! @ref LLP 0008#replica-wire-contract
    use crate::storage::sync::Item;
    use serde::{Deserialize, Serialize};
    pub const MAX_FRAME: usize = 16 * 1024 * 1024;
    #[derive(Serialize, Deserialize)]
    #[serde(tag = "op", rename_all = "snake_case")]
    pub enum Request {
        Inventory {
            tombstones: bool,
            #[serde(default, skip_serializing_if = "Option::is_none")]
            resume: Option<[u8; 16]>,
            after: Option<String>,
        },
        Get {
            id: String,
        },
        Finish,
    }
    #[derive(Serialize, Deserialize)]
    #[serde(tag = "result", rename_all = "snake_case")]
    pub enum Response {
        Item { item: Option<Item> },
        Done,
    }
}
