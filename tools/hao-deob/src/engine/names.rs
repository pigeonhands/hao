//! Naming members in reports.

use hao::dotnet::entries::{Entry, Method};

/// `Namespace.Type::Method`, the way a report names a method; just the method
/// name for one that belongs to no type.
pub fn method_full_name(method: &Entry<Method>) -> String {
    let method = method.get();
    match method.declaring_type.upgrade() {
        Some(owner) => format!("{}::{}", owner.get().full_name(), method.name),
        None => method.name.clone(),
    }
}
