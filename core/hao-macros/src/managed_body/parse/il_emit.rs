//! Parsing for `il_emit!`: `emitter: <expr>,` followed by a `managed_body!`
//! grammar whose `result:` clause is optional (defaults to void).

use syn::parse::{Parse, ParseStream};
use syn::{Expr, Token};

use super::kw;
use super::parse_managed_body;
use crate::managed_body::model::IlEmit;
use crate::type_token::TypeToken;

impl Parse for IlEmit {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        input.parse::<kw::emitter>()?;
        input.parse::<Token![:]>()?;
        let emitter: Expr = input.parse()?;
        input.parse::<Token![,]>()?;
        // The rest is a managed_body! grammar; with no return value it needs no
        // `result:`, so default it to void.
        let body = parse_managed_body(input, Some(TypeToken::Void))?;
        Ok(IlEmit { emitter, body })
    }
}
