use laravel::config::Config;
use laravel::prelude::*;

use crate::config::{Tenancy, central_domains};
use crate::middleware::tenants_only;

/// Rutas que sólo existen en los dominios centrales. Con la librería apagada no llevan dominio.
///
/// Las rutas con dominio ganan a las que no lo tienen: `/` puede estar aquí y en [`tenant_routes`].
///
/// ```ignore
/// .with_routing(|routing, config| {
///     let config = config.clone();
///     routing.web(move |route| {
///         central_routes(route, &config, |route| { route.get("/", landing::show); });
///         tenant_routes(route, &config, |route| { route.get("/", home); });
///     });
/// })
/// ```
pub fn central_routes(route: &mut Router, config: &Config, routes: impl Fn(&mut Router)) {
    if !config.section::<Tenancy>().enabled {
        return routes(route);
    }

    for domain in central_domains(config) {
        route.domain(&domain).group(&routes);
    }
}

/// Rutas de los inquilinos: en un dominio central son un 404, y con la librería apagada no existen.
pub fn tenant_routes(route: &mut Router, config: &Config, routes: impl FnOnce(&mut Router)) {
    if config.section::<Tenancy>().enabled {
        route.middleware(tenants_only).group(routes);
    }
}
