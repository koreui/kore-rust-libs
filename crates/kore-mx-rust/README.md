# kore-mx-rust

Los 32 estados, los códigos postales de SEPOMEX y el importe en letra. Requiere PostgreSQL.

## Instalación

```toml
[dependencies]
kore-mx-rust = { git = "https://github.com/koreui/kore-rust-libs", branch = "0.x" }
```

```rust
// src/app.rs
.with_providers(|providers| {
    providers.add(kore_mx::MxProvider);
})
.with_seeders(|seeders, _| {
    seeders.discover("kore_mx"); // db:seed mx_states
})
```

| Variable | Por defecto | Para qué |
|---|---|---|
| `MX_ENABLED` | `false` | Registra `mx:sepomex:import`. Las tablas existen siempre |
| `MX_CACHE_TTL` | `86400` | Segundos que una consulta pasa en caché |
| `MX_CACHE_STORE` | el de la aplicación | Store aparte |

La aplicación las cambia con `config.section_mut::<kore_mx::Mx>()`. La librería no registra rutas.

## Códigos postales

```rust
let found: Option<PostalCode> = kore_mx::lookup("01000").await?;
```

`PostalCode` se serializa con `postal_code`, `state`, `municipality`, `city` y `settlements`. `None` es que no existe o que no son cinco dígitos; `is_well_formed` distingue los dos casos.

## Importar el catálogo

Se descarga en texto desde la página de Correos de México.

```bash
mx:sepomex:import storage/app/CPdescarga.txt
mx:sepomex:import --url=https://…/CPdescarga.txt --dry-run
```

- Acepta el oficial (`|`, ISO-8859-1) y las copias en coma y UTF-8. Rechaza otras codificaciones y las mezclas.
- Rechaza un archivo con la última línea cortada o sin asentamientos. Uno cortado justo al final de una línea no se distingue de uno completo: revisa el total que imprime.
- Escribe todo en una transacción. Repetirlo actualiza sin duplicar y no borra lo que SEPOMEX retira, para no romper direcciones guardadas.
- Al terminar olvida las consultas en caché. Con el store `memory`, sólo las de su propio proceso: los servidores conservan las suyas hasta `MX_CACHE_TTL`. Si cambias el catálogo de otra forma, llama a `forget_lookups()`.

## Importe en letra

```rust
amount_in_words(&"1234.56".parse()?, &Currency::MXN)?;
// UN MIL DOSCIENTOS TREINTA Y CUATRO PESOS 56/100 M.N.
```

De 0 a 999,999,999,999.99; fuera de ahí, o en negativo, `AmountOutOfRange` (422). Redondea a centavos, con medio centavo hacia arriba. `1` da «UN PESO» y los millones exactos «UN MILLÓN DE PESOS». Hay `Currency::MXN` y `Currency::USD`; otra moneda se define con su singular, plural y sufijo, siempre en masculino.
