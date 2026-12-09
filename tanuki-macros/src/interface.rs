//! `#[interface("name")]` on an inline module: see the spec's "Interfaces".
//!
//! Where an item corresponds to something the user wrote (a method, a
//! parameter, `Properties`, `Event`), the generated code reuses the user's
//! identifier tokens, so rust-analyzer's goto-definition lands on the user's
//! definition. New items take the span of the attribute's name literal.
//! Locals the generated code introduces use `Span::mixed_site()`, so they
//! can't capture a user's parameter of the same name.

use proc_macro2::{Span, TokenStream};
use quote::{quote, quote_spanned};
use syn::{
    Attribute, Error, FnArg, Ident, Item, ItemMod, ItemTrait, LitStr, Pat, ReceiverKind, Result,
    ReturnType, Safety, TraitItem, TraitItemFn, Type, ext::IdentExt, parse_quote, spanned::Spanned,
};

/// On any error the module is emitted unchanged next to the `compile_error!`,
/// so that the user's items keep resolving (and the editor keeps working
/// while the module is half-typed).
pub fn expand(attr: TokenStream, item: TokenStream) -> TokenStream {
    match try_expand(attr, item.clone()) {
        Ok(expanded) => expanded,
        Err(error) => {
            let error = error.into_compile_error();
            quote! { #item #error }
        }
    }
}

fn try_expand(attr: TokenStream, item: TokenStream) -> Result<TokenStream> {
    let name: LitStr = syn::parse2(attr).map_err(|e| {
        Error::new(
            e.span(),
            "expected the interface name: `#[interface(\"tanuki.on_off\")]`",
        )
    })?;
    check_dotted(&name.value()).map_err(|why| {
        Error::new(
            name.span(),
            format!("invalid interface name {:?}: {why}", name.value()),
        )
    })?;
    let mut module: ItemMod = syn::parse2(item)?;
    let Some((_, items)) = &mut module.content else {
        return Err(Error::new_spanned(
            &module.ident,
            "`#[interface]` needs an inline module (`mod name { .. }`)",
        ));
    };

    let parts = Parts::scan(items, &module.ident)?;
    let generated = parts.generate(&name);
    items.push(Item::Verbatim(generated));
    Ok(quote! { #module })
}

/// The user-written parts of the interface.
struct Parts {
    properties: Ident,
    event: Option<Ident>,
    methods_trait: Option<Ident>,
    methods: Vec<Method>,
    /// Whether `Methods` can be implemented for every type: it has no methods
    /// and no supertraits that such an impl would have to satisfy.
    blanket: bool,
}

struct Method {
    ident: Ident,
    docs: Vec<Attribute>,
    params: Vec<(Ident, Type)>,
    returns: Type,
}

impl Parts {
    /// Finds `Properties`, `Event` and `Methods`, and adds the derives to
    /// every struct and enum.
    fn scan(items: &mut [Item], module: &Ident) -> Result<Self> {
        let mut properties = None;
        let mut event = None;
        let mut methods_trait = None;
        let mut methods = Vec::new();
        let mut blanket = true;
        let mut errors: Option<Error> = None;
        let mut fail = |error: Error| match &mut errors {
            Some(errors) => errors.combine(error),
            None => errors = Some(error),
        };

        for item in items.iter_mut() {
            match item {
                Item::Struct(item) => {
                    if item.ident == "Event" {
                        fail(Error::new_spanned(&item.ident, "`Event` must be an enum"));
                    }
                    if item.ident == "Properties" {
                        properties = Some(item.ident.clone());
                    }
                    item.attrs.insert(0, derives());
                }
                Item::Enum(item) => {
                    if item.ident == "Properties" {
                        fail(Error::new_spanned(
                            &item.ident,
                            "`Properties` must be a struct",
                        ));
                    }
                    if item.ident == "Event" {
                        event = Some(item.ident.clone());
                    }
                    item.attrs.insert(0, derives());
                }
                Item::Trait(item) if item.ident == "Methods" => {
                    // The trait stays as written, apart from this: the lint
                    // asks for `Send` bounds the async client doesn't need
                    // (it asks `dispatch(..): Send` instead).
                    item.attrs
                        .push(parse_quote! { #[allow(async_fn_in_trait)] });
                    match parse_methods(item) {
                        Ok(parsed) => methods = parsed,
                        Err(error) => fail(error),
                    }
                    blanket = methods.is_empty() && item.supertraits.is_empty();
                    methods_trait = Some(item.ident.clone());
                }
                _ => {}
            }
        }
        if properties.is_none() {
            fail(Error::new_spanned(
                module,
                "an interface needs a `Properties` struct",
            ));
        }
        if let Some(errors) = errors {
            return Err(errors);
        }
        Ok(Self {
            properties: properties.expect("checked above"),
            event,
            methods_trait,
            methods,
            blanket,
        })
    }

    fn generate(&self, name: &LitStr) -> TokenStream {
        let span = name.span();
        let interface = Ident::new("Interface", span);
        let proxy = Ident::new("Proxy", span);
        let properties = &self.properties;
        let methods_trait = self
            .methods_trait
            .clone()
            .unwrap_or_else(|| Ident::new("Methods", span));

        // The `Methods` trait, when the user didn't write one, and the blanket
        // impl when there is nothing to implement.
        let missing_trait = self
            .methods_trait
            .is_none()
            .then(|| quote_spanned! { span=> pub trait #methods_trait {} });
        let blanket = self.blanket.then(|| {
            quote_spanned! { span=>
                impl<T: ?::core::marker::Sized> #methods_trait for T {}
            }
        });

        let (event_type, event_desc) = match &self.event {
            Some(event) => (
                quote! { #event },
                quote! { ::core::option::Option::Some(<#event as ::tanuki::Data>::describe()) },
            ),
            None => (
                quote! { ::tanuki::__private::Never },
                quote! { ::core::option::Option::None },
            ),
        };
        let descs = self.methods.iter().map(Method::description);
        let name_str = name.value();
        let name_lit = LitStr::new(&name_str, span);

        let provider = Ident::new("provider", Span::mixed_site());
        let method = Ident::new("method", Span::mixed_site());
        let args = Ident::new("args", Span::mixed_site());
        let arms = self
            .methods
            .iter()
            .map(|m| m.dispatch_arm(&provider, &args));
        // With nothing to dispatch to, the arguments are never looked at.
        let unused = self
            .methods
            .is_empty()
            .then(|| quote! { let _ = (#provider, #args); });
        let proxy_methods = self.methods.iter().map(Method::proxy_method);

        quote_spanned! { span=>
            #missing_trait
            #blanket

            #[doc = "Marker for the interface: its `Interface`, `Serve` and `Callable` impls."]
            pub enum #interface {}

            impl ::tanuki::Interface for #interface {
                const NAME: &'static str = #name_lit;
                type Properties = #properties;
                type Event = #event_type;

                fn describe() -> ::tanuki::InterfaceDescription {
                    ::tanuki::__private::interface_desc(
                        #name_lit,
                        <#properties as ::tanuki::Data>::describe(),
                        #event_desc,
                        [#(#descs),*],
                    )
                }
            }

            impl ::tanuki::Properties for #properties {
                type Interface = #interface;
            }

            impl<M: #methods_trait> ::tanuki::Serve<M> for #interface {
                async fn dispatch(
                    #provider: &M,
                    #method: &::tanuki::MethodName,
                    #args: ::tanuki::Value,
                ) -> ::core::result::Result<::tanuki::Value, ::tanuki::ProviderError> {
                    #unused
                    match #method.as_str() {
                        #(#arms)*
                        _ => ::core::result::Result::Err(::tanuki::ProviderError::UnknownMethod),
                    }
                }
            }

            #[doc = "Calls the methods of the interface on one instance; see `Client::proxy`."]
            #[derive(::core::clone::Clone)]
            #[allow(dead_code, reason = "an interface without methods never reads the fields")]
            pub struct #proxy {
                client: ::tanuki::Client,
                key: ::tanuki::InstanceKey,
                timeout: ::core::option::Option<::core::time::Duration>,
            }

            impl #proxy {
                #(#proxy_methods)*

                #[doc = "Lets the server fail calls through this proxy after `timeout`."]
                #[must_use]
                pub fn with_timeout(mut self, timeout: ::core::time::Duration) -> Self {
                    self.timeout = ::core::option::Option::Some(timeout);
                    self
                }
            }

            impl ::tanuki::Callable for #interface {
                type Proxy = #proxy;

                fn proxy(client: ::tanuki::Client, key: ::tanuki::InstanceKey) -> #proxy {
                    #proxy { client, key, timeout: ::core::option::Option::None }
                }
            }
        }
    }
}

fn derives() -> Attribute {
    parse_quote! {
        #[derive(
            ::tanuki::Data,
            ::core::clone::Clone,
            ::core::fmt::Debug,
            ::core::cmp::PartialEq,
        )]
    }
}

impl Method {
    /// The wire name of the method, as a literal with the user's span.
    fn key(&self) -> LitStr {
        LitStr::new(&self.ident.unraw().to_string(), self.ident.span())
    }

    /// `method_desc("set", fields([field_desc::<bool>("on", false)]), <R>::describe())`
    fn description(&self) -> TokenStream {
        let key = self.key();
        let params = self.params.iter().map(|(ident, ty)| {
            let pkey = LitStr::new(&ident.unraw().to_string(), ident.span());
            quote! { ::tanuki::__private::field_desc::<#ty>(#pkey, false) }
        });
        let returns = &self.returns;
        quote! {
            ::tanuki::__private::method_desc(
                #key,
                ::tanuki::__private::fields([#(#params),*]),
                <#returns as ::tanuki::Data>::describe(),
            )
        }
    }

    /// One arm of `match method.as_str()`: decode the arguments by name,
    /// call, encode the return value.
    fn dispatch_arm(&self, provider: &Ident, args: &Ident) -> TokenStream {
        let (key, ident) = (self.key(), &self.ident);
        let names = self.params.iter().map(|(ident, _)| ident);
        let open = if self.params.is_empty() {
            quote! { let _ = ::tanuki::__private::arguments(#args)?; }
        } else {
            quote! { let mut arguments = ::tanuki::__private::arguments(#args)?; }
        };
        let reads = self.params.iter().map(|(ident, _)| {
            let pkey = LitStr::new(&ident.unraw().to_string(), ident.span());
            quote! { let #ident = ::tanuki::__private::argument(&mut arguments, #pkey)?; }
        });
        let names = quote! { #(#names),* };
        quote! {
            #key => {
                #open
                #(#reads)*
                let returned = #provider.#ident(#names).await;
                ::core::result::Result::Ok(::tanuki::Data::to_value(&returned))
            }
        }
    }

    fn proxy_method(&self) -> TokenStream {
        let (key, ident, returns) = (self.key(), &self.ident, &self.returns);
        let docs = &self.docs;
        let params = self.params.iter().map(|(ident, ty)| quote! { #ident: #ty });
        let entries = self.params.iter().map(|(ident, _)| {
            let pkey = LitStr::new(&ident.unraw().to_string(), ident.span());
            quote! { (#pkey, ::tanuki::Data::to_value(&#ident)) }
        });
        quote! {
            #(#docs)*
            pub async fn #ident(&self #(, #params)*)
                -> ::core::result::Result<#returns, ::tanuki::CallError>
            {
                let args = ::tanuki::__private::map([#(#entries),*]);
                ::tanuki::__private_client::call(&self.client, &self.key, #key, args, self.timeout)
                    .await
            }
        }
    }
}

/// The methods of the `Methods` trait; reports every problem at once.
fn parse_methods(item: &ItemTrait) -> Result<Vec<Method>> {
    let mut errors: Option<Error> = None;
    let mut methods = Vec::new();
    if !item.generics.params.is_empty() || item.generics.where_clause.is_some() {
        return Err(Error::new_spanned(
            &item.generics,
            "the `Methods` trait can't be generic",
        ));
    }
    for trait_item in &item.items {
        let TraitItem::Fn(function) = trait_item else {
            errors = combine(
                errors,
                Error::new_spanned(
                    trait_item,
                    "the `Methods` trait holds only `async fn` methods",
                ),
            );
            continue;
        };
        match parse_method(function) {
            Ok(method) => methods.push(method),
            Err(error) => errors = combine(errors, error),
        }
    }
    errors.map_or(Ok(methods), Err)
}

fn combine(errors: Option<Error>, error: Error) -> Option<Error> {
    Some(match errors {
        Some(mut errors) => {
            errors.combine(error);
            errors
        }
        None => error,
    })
}

fn parse_method(function: &TraitItemFn) -> Result<Method> {
    let sig = &function.sig;
    let name = sig.ident.unraw().to_string();
    check_single(&name).map_err(|why| {
        Error::new_spanned(&sig.ident, format!("invalid method name {name:?}: {why}"))
    })?;
    if sig.asyncness.is_none() {
        return Err(Error::new_spanned(
            sig.fn_token,
            "interface methods must be `async fn`",
        ));
    }
    if sig.constness.is_some() || sig.abi.is_some() || !matches!(sig.safety, Safety::Default) {
        return Err(Error::new_spanned(
            sig,
            "interface methods can't be `const`, `unsafe`, `safe` or `extern`",
        ));
    }
    if !sig.generics.params.is_empty() || sig.generics.where_clause.is_some() {
        return Err(Error::new_spanned(
            &sig.generics,
            "interface methods can't have generics or where clauses",
        ));
    }
    if let Some(variadic) = &sig.variadic {
        return Err(Error::new_spanned(
            variadic,
            "interface methods can't be variadic",
        ));
    }

    let mut inputs = sig.inputs.iter();
    match inputs.next() {
        Some(FnArg::Receiver(receiver))
            if receiver.mutability.is_none()
                && matches!(receiver.kind, ReceiverKind::Reference(_, None, None)) => {}
        Some(first @ FnArg::Receiver(_)) => {
            return Err(Error::new_spanned(
                first,
                "interface methods take `&self`, not another receiver",
            ));
        }
        _ => {
            return Err(Error::new(
                sig.paren_token.span.join(),
                "interface methods need a `&self` receiver",
            ));
        }
    }
    let mut params = Vec::new();
    for input in inputs {
        let FnArg::Typed(typed) = input else {
            return Err(Error::new_spanned(input, "unexpected receiver"));
        };
        match &*typed.pat {
            Pat::Ident(pat)
                if pat.by_ref.is_none() && pat.mutability.is_none() && pat.subpat.is_none() =>
            {
                params.push((pat.ident.clone(), (*typed.ty).clone()));
            }
            pat => {
                return Err(Error::new(
                    pat.span(),
                    "interface parameters are named by plain identifiers, not patterns",
                ));
            }
        }
    }
    let returns: Type = match &sig.output {
        ReturnType::Default => parse_quote! { () },
        ReturnType::Type(_, ty) => (**ty).clone(),
    };
    let docs = function
        .attrs
        .iter()
        .filter(|attr| attr.path().is_ident("doc"))
        .cloned()
        .collect();
    Ok(Method {
        ident: sig.ident.clone(),
        docs,
        params,
        returns,
    })
}

// The name rules of `InterfaceName` and `MethodName` in `tanuki-protocol`,
// which depends on this crate; keep them in step with `names.rs`.

fn check_segment(segment: &str) -> std::result::Result<(), String> {
    if segment.is_empty() {
        return Err("names can't be empty or have empty segments".into());
    }
    match segment
        .chars()
        .find(|c| !matches!(c, 'a'..='z' | '0'..='9' | '_'))
    {
        Some(c) => Err(format!(
            "invalid character {c:?}; names use a-z, 0-9 and `_`, with `.` between segments"
        )),
        None => Ok(()),
    }
}

/// `[a-z0-9_]+` segments joined by `.`.
fn check_dotted(name: &str) -> std::result::Result<(), String> {
    name.split('.').try_for_each(check_segment)
}

/// A single `[a-z0-9_]+` segment.
fn check_single(name: &str) -> std::result::Result<(), String> {
    if name.contains('.') {
        return Err("invalid character '.'".into());
    }
    check_segment(name)
}
