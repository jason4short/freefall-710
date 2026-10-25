use proc_macro::TokenStream;
use quote::quote;
use syn::{ItemFn, ReturnType, parse_macro_input};

/// Marks a test. Use in place of `#[test]`, for every test.
///
/// Firmware tasks keep their state in statics, so one process can only ever
/// run the firmware once. The test body therefore runs in a child process of
/// its own; the `#[test]` that the harness sees just launches it and reports
/// its outcome. Tests that never start a task do not need the isolation, but
/// get it anyway so that there is one way to write a test.
///
/// As with `#[test]`, the function may return a `Result`.
#[proc_macro_attribute]
pub fn test(_args: TokenStream, item: TokenStream) -> TokenStream {
    let ItemFn { attrs, vis, sig, block } = parse_macro_input!(item as ItemFn);
    let name = &sig.ident;
    let output = match &sig.output {
        ReturnType::Default => quote!(()),
        ReturnType::Type(_, ty) => quote!(#ty),
    };
    quote! {
        #(#attrs)*
        #[::core::prelude::v1::test]
        #vis fn #name() {
            ::freefall_test::isolate::run(
                ::core::module_path!(),
                ::core::stringify!(#name),
                || -> #output #block,
            )
        }
    }
    .into()
}
