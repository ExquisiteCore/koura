use proc_macro::TokenStream;
use proc_macro2::{Span, TokenStream as TokenStream2};
use quote::quote;
use syn::{
    Ident, Item, Path, Token, Type, TypePath,
    parse::{Parse, ParseStream},
};

use crate::path::resolve_crate_path;

mod kw {
    syn::custom_keyword!(response);
}

struct ServiceDispatchArgs {
    services: Vec<TypePath>,
    response: Option<Type>,
    crate_path: Option<Path>,
}

impl Parse for ServiceDispatchArgs {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        let mut services = Vec::new();
        let mut response = None;
        let mut crate_path = None;

        while !input.is_empty() {
            if input.peek(kw::response) && input.peek2(Token![=]) {
                let _ = input.parse::<kw::response>()?;
                let _ = input.parse::<Token![=]>()?;
                let ty: Type = input.parse()?;
                if response.replace(ty).is_some() {
                    return Err(input.error("duplicate `response` argument"));
                }
            } else if input.peek(Token![crate]) && input.peek2(Token![=]) {
                let _ = input.parse::<Token![crate]>()?;
                let _ = input.parse::<Token![=]>()?;
                let path: Path = input.parse()?;
                if crate_path.replace(path).is_some() {
                    return Err(input.error("duplicate `crate` argument"));
                }
            } else {
                services.push(input.parse::<TypePath>()?);
            }

            if input.is_empty() {
                break;
            }
            let _ = input.parse::<Token![,]>()?;
        }

        if services.is_empty() {
            return Err(input.error("service_dispatch requires at least one service type"));
        }

        Ok(Self {
            services,
            response,
            crate_path,
        })
    }
}

pub(crate) fn expand_service_dispatch(
    attr: TokenStream,
    item: TokenStream,
) -> syn::Result<TokenStream2> {
    let args: ServiceDispatchArgs = syn::parse(attr)?;
    let input_item: Item = syn::parse(item)?;
    let krate = resolve_crate_path(args.crate_path.as_ref());
    expand_service_dispatch_tokens(&input_item, &args.services, args.response.as_ref(), &krate)
}

fn expand_service_dispatch_tokens(
    input_item: &Item,
    services: &[TypePath],
    response: Option<&Type>,
    krate: &TokenStream2,
) -> syn::Result<TokenStream2> {
    let (name, generics) = match input_item {
        Item::Struct(item) => (&item.ident, &item.generics),
        Item::Enum(item) => (&item.ident, &item.generics),
        _ => {
            return Err(syn::Error::new_spanned(
                input_item,
                "service_dispatch can only be applied to struct or enum",
            ));
        }
    };
    let (impl_generics, ty_generics, where_clause) = generics.split_for_impl();
    let first_service = &services[0];
    let req_ty = quote!(#name #ty_generics);

    let proto_consts: Vec<Ident> = (0..services.len())
        .map(|i| Ident::new(&format!("__KOURA_PROTO_{i}"), Span::call_site()))
        .collect();

    let proto_const_defs: Vec<TokenStream2> = services
        .iter()
        .zip(&proto_consts)
        .map(|(svc, ident)| {
            quote! {
                const #ident: #krate::service::__private::ProtocolSet =
                    <#svc as #krate::service::Service<#req_ty>>::METADATA.support_protocols;
            }
        })
        .collect();

    let mut pair_checks = Vec::new();
    for i in 0..services.len() {
        for j in (i + 1)..services.len() {
            let lhs_svc = &services[i];
            let rhs_svc = &services[j];
            let lhs_const = &proto_consts[i];
            let rhs_const = &proto_consts[j];
            pair_checks.push(quote! {
                assert!(
                    matches!(
                        #krate::service::__private::enum_set_intersection!(#lhs_const, #rhs_const),
                        __EMPTY
                    ),
                    concat!(
                        "overlapping support_protocols between ",
                        stringify!(#lhs_svc),
                        " and ",
                        stringify!(#rhs_svc),
                    ),
                );
            });
        }
    }

    let const_checks_body = quote! {
        const __EMPTY: #krate::service::__private::ProtocolSet =
            #krate::service::__private::ProtocolSet::empty();

        #(#proto_const_defs)*

        #(
            assert!(
                !matches!(#proto_consts, __EMPTY),
                concat!(
                    "service ",
                    stringify!(#services),
                    " support_protocols must not be empty",
                ),
            );
        )*

        #(#pair_checks)*
    };

    let (top_level_check, inline_check) = if generics.params.is_empty() {
        (quote!(const _: () = { #const_checks_body };), quote!())
    } else {
        (quote!(), quote!(const { #const_checks_body };))
    };

    let mut union_defs = Vec::new();
    let union_idents: Vec<Ident> = (0..services.len())
        .map(|i| Ident::new(&format!("__KOURA_UNION_{i}"), Span::call_site()))
        .collect();
    let first_proto = &proto_consts[0];
    let first_union = &union_idents[0];
    union_defs.push(quote! {
        const #first_union: #krate::service::__private::ProtocolSet = #first_proto;
    });
    for i in 1..services.len() {
        let prev_union = &union_idents[i - 1];
        let cur_proto = &proto_consts[i];
        let cur_union = &union_idents[i];
        union_defs.push(quote! {
            const #cur_union: #krate::service::__private::ProtocolSet =
                #krate::service::__private::enum_set_union!(#prev_union, #cur_proto);
        });
    }
    let final_union = union_idents.last().unwrap();

    let response_ty = match response {
        Some(ty) => quote!(#ty),
        None => quote!(<#first_service as #krate::service::Service<Self>>::Response),
    };

    let expand = quote! {
        #input_item

        #top_level_check

        impl #impl_generics #krate::service::DispatchRequest for #name #ty_generics #where_clause {
            type Response = #response_ty;

            fn dispatch<'a>(
                self,
                ctx: &'a #krate::service::ServiceContext,
            ) -> impl ::core::future::Future<
                Output = #krate::service::__private::anyhow::Result<Self::Response>,
            > + ::core::marker::Send + 'a {
                #inline_check
                async move {
                    let __protocol = ctx.app_info().protocol;
                    #(
                        if <#services as #krate::service::Service<Self>>::METADATA
                            .support_protocols
                            .contains(__protocol)
                        {
                            return ctx.send_with::<#services, Self>(self).await;
                        }
                    )*
                    const __SUPPORTED: #krate::service::__private::ProtocolSet = {
                        #(#proto_const_defs)*
                        #(#union_defs)*
                        #final_union
                    };
                    Err(#krate::service::UnsupportedProtocolError {
                        command: stringify!(#name),
                        current: __protocol,
                        supported: __SUPPORTED,
                    }
                    .into())
                }
            }
        }
    };

    Ok(expand)
}

#[cfg(test)]
mod tests {
    use quote::quote;
    use syn::{Item, parse_quote, parse2};

    use super::{ServiceDispatchArgs, expand_service_dispatch_tokens};
    use crate::path::resolve_crate_path;

    #[test]
    fn service_dispatch_parses_services_and_crate_override() {
        let args: ServiceDispatchArgs = parse2(quote!(
            ServicePc,
            mod_a::ServiceAndroid,
            response = HeartBeatResp,
            crate = my_core
        ))
        .unwrap();
        assert_eq!(args.services.len(), 2);
        assert!(args.response.is_some());
        assert!(args.crate_path.is_some());
    }

    #[test]
    fn service_dispatch_rejects_empty_service_list() {
        let parsed: syn::Result<ServiceDispatchArgs> = parse2(quote!());
        assert!(parsed.is_err());
    }

    #[test]
    fn service_dispatch_generates_dispatch_and_overlap_checks() {
        let input: Item = parse_quote! {
            pub struct HeartBeatReq;
        };
        let args: ServiceDispatchArgs = parse2(quote!(
            HeartBeatPc,
            HeartBeatAndroid,
            response = HeartBeatResp,
            crate = my_core
        ))
        .unwrap();
        let krate = resolve_crate_path(args.crate_path.as_ref());

        let expanded = expand_service_dispatch_tokens(
            &input,
            &args.services,
            args.response.as_ref(),
            &krate,
        )
        .unwrap()
        .to_string();

        assert!(expanded.contains("my_core :: service :: DispatchRequest for HeartBeatReq"));
        assert!(expanded.contains("type Response = HeartBeatResp ;"));
        assert!(expanded.contains("enum_set_intersection !"));
        assert!(expanded.contains("enum_set_union !"));
        assert!(expanded.contains("send_with :: < HeartBeatPc , Self >"));
        assert!(expanded.contains("send_with :: < HeartBeatAndroid , Self >"));
    }
}
