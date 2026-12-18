//! `#[measurement]` and `#[calibration]`: the Rust form of the C server's
//! `XCP_MEAS` and `XCP_CAL`. Use them through `xcp_server`.

use std::ffi::CString;

use proc_macro::TokenStream;
use proc_macro2::Literal;
use quote::quote;
use syn::parse::{Parse, ParseStream};
use syn::{Error, Expr, Ident, ItemStatic, StaticMutability, Token, parse_macro_input};

/// `event = EV_10MS`
struct EventArg(Expr);

impl Parse for EventArg {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        let key: Ident = input.parse()?;
        if key != "event" {
            return Err(Error::new(
                key.span(),
                "expected `event = <an xcp_server::Event static>`",
            ));
        }
        input.parse::<Token![=]>()?;
        let event = input.parse()?;
        if !input.is_empty() {
            return Err(input.error("unexpected tokens after the event"));
        }
        Ok(Self(event))
    }
}

fn expand(item: ItemStatic, event: Option<Expr>) -> TokenStream {
    if !matches!(item.mutability, StaticMutability::None) {
        return Error::new_spanned(
            &item.mutability,
            "write `static NAME: T = value;` and use .get() and .set()",
        )
        .to_compile_error()
        .into();
    }
    let ItemStatic {
        attrs,
        vis,
        ident,
        ty,
        expr,
        ..
    } = item;
    let name = ident.to_string();
    let c_name = Literal::c_string(&CString::new(name.clone()).expect("an identifier has no NUL"));
    let (kind, event) = match event {
        Some(e) => (quote!(Measurement), quote!((#e).name)),
        None => (quote!(Calibration), quote!(c"")),
    };
    quote! {
        #(#attrs)*
        #[allow(non_upper_case_globals)]
        #vis static #ident: ::xcp_server::Var<#ty> = {
            // The value itself. It has the variable's name as its symbol, as
            // in C, and as its name in the debug information, where the A2L
            // generator looks up the type.
            #[unsafe(export_name = #name)]
            static mut #ident: #ty = #expr;

            #[used]
            #[unsafe(link_section = "xcp_symbols")]
            static RECORD: ::xcp_server::Symbol = ::xcp_server::Symbol::new(
                #c_name,
                #event,
                ::xcp_server::Kind::#kind,
                ::core::mem::size_of::<#ty>(),
                (&raw const #ident).cast(),
            );

            // SAFETY: the value is private to this block.
            unsafe { ::xcp_server::Var::from_raw(&raw mut #ident) }
        };
    }
    .into()
}

/// A value the master can watch, sampled on an event channel:
///
/// ```ignore
/// static EV_10MS: Event = Event::new(c"10ms", 10, Unit::Ms1);
///
/// #[measurement(event = EV_10MS)]
/// static counter: u32 = 0;
///
/// counter.set(counter.get() + 1);
/// ```
///
/// The static becomes an `xcp_server::Var<T>`. The value is a plain object
/// with the static's name as its symbol, and a record in linker section
/// `xcp_symbols` names it, its size and its event for `xcp-a2l`.
#[proc_macro_attribute]
pub fn measurement(args: TokenStream, item: TokenStream) -> TokenStream {
    let EventArg(event) = parse_macro_input!(args as EventArg);
    expand(parse_macro_input!(item as ItemStatic), Some(event))
}

/// A value the master can tune:
///
/// ```ignore
/// #[calibration]
/// static gain: f32 = 1.0;
///
/// let y = gain.get() * x;
/// ```
///
/// See [`macro@measurement`] for what the static becomes.
#[proc_macro_attribute]
pub fn calibration(args: TokenStream, item: TokenStream) -> TokenStream {
    if !args.is_empty() {
        return Error::new(
            proc_macro2::Span::call_site(),
            "#[calibration] takes no arguments",
        )
        .to_compile_error()
        .into();
    }
    expand(parse_macro_input!(item as ItemStatic), None)
}
