//! Safe wrappers around Blitz DOM geometry queries.
//!
//! Blitz can leave inline-layout style spans pointing at nodes that were just
//! removed while search highlights are rebuilt. Querying the bounding rect of
//! such an inline node before the next layout pass panics. A failed query is
//! retried after the next layout pass, so treat it as a miss here.

use std::panic::{AssertUnwindSafe, catch_unwind};

use blitz_dom::{BaseDocument, BoundingRect, NodeId};

pub fn client_bounding_rect(doc: &BaseDocument, node_id: NodeId) -> Option<BoundingRect> {
    if doc.get_node(node_id).is_none() {
        return None;
    }

    let previous_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(|_| {}));
    let result = catch_unwind(AssertUnwindSafe(|| doc.get_client_bounding_rect(node_id)));
    std::panic::set_hook(previous_hook);
    result.unwrap_or(None)
}
