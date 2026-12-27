//! La regla de arquitectura: en el código fuente nadie consulta un modelo de inquilino sin filtrar.
//!
//! Complementa al rechazo en ejecución, que sólo ve las consultas que un test llega a ejecutar.
//!
//! ```ignore
//! // tests/architecture.rs
//! #[test]
//! fn tenant_models_are_only_queried_through_their_scope() {
//!     ferrum_tenancy::testing::assert_scoped("src");
//! }
//! ```

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::{Path, PathBuf};
use std::{fs, io};

use laravel::str::Str;
use proc_macro2::{Delimiter, Group, Span, TokenStream, TokenTree};

use crate::sql::{self, Table};

/// Lo que `#[model]` genera sin filtrar. `create` e `insert` no están: exigen un `TenantId`, que
/// sólo puede ser el actual.
const UNSCOPED: &[&str] = &[
    "query",
    "all",
    "find",
    "find_or_fail",
    "find_many",
    "first_where",
    "destroy",
    "first_or_create",
    "update_or_create",
    "upsert",
    "search",
    "META",
];

/// Funciones del constructor de consultas y de validación que reciben el nombre de una tabla.
const TAKES_TABLE: &[&str] = &[
    "table",
    "from",
    "join",
    "left_join",
    "right_join",
    "cross_join",
    "exists",
    "unique",
];

const RELATIONS: &[&str] = &[
    "has_one",
    "has_many",
    "has_one_through",
    "has_many_through",
    "belongs_to",
    "belongs_to_many",
    "morph_one",
    "morph_many",
    "morph_to_many",
    "morphed_by_many",
];

/// Un uso de un modelo de inquilino que se salta el filtro.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct UnscopedUse {
    pub file: PathBuf,
    pub line: usize,
    /// El modelo, o vacío si el archivo no se pudo analizar.
    pub model: String,
    pub reason: String,
}

impl fmt::Display for UnscopedUse {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}:{}: ", self.file.display(), self.line)?;

        if !self.model.is_empty() {
            write!(formatter, "{}: ", self.model)?;
        }

        formatter.write_str(&self.reason)
    }
}

/// Falla con todos los usos sin filtrar que haya bajo `directory`, relativo al `Cargo.toml` del
/// proyecto que ejecuta el test.
///
/// # Panics
///
/// Si hay alguno, si la carpeta no se puede leer o si no contiene código de Rust.
#[track_caller]
pub fn assert_scoped(directory: impl AsRef<Path>) {
    let directory = directory.as_ref();
    let (uses, error) = match unscoped_uses(directory) {
        Ok(uses) => (uses, None),
        Err(error) => (Vec::new(), Some(error)),
    };

    assert!(
        error.is_none(),
        "no se puede analizar {}: {}",
        directory.display(),
        error.map(|error| error.to_string()).unwrap_or_default(),
    );
    assert!(
        uses.is_empty(),
        "modelos de inquilino consultados sin `scoped()` ni `in_tenant()`:\n  {}\n",
        uses.iter().map(ToString::to_string).collect::<Vec<_>>().join("\n  "),
    );
}

/// Los usos sin filtrar de los modelos adoptados con `belongs_to_tenant!` bajo `directory`.
///
/// # Errors
///
/// Si la carpeta no se puede leer o no contiene código de Rust: un análisis vacío no demuestra nada.
pub fn unscoped_uses(directory: impl AsRef<Path>) -> io::Result<Vec<UnscopedUse>> {
    let directory = directory.as_ref();
    let mut paths = Vec::new();
    rust_files(directory, &mut paths)?;
    paths.sort();

    if paths.is_empty() {
        return Err(io::Error::new(io::ErrorKind::NotFound, "no contiene archivos .rs"));
    }

    let mut files = Vec::new();
    for path in paths {
        let code = fs::read_to_string(&path)?;
        files.push((path, code));
    }

    Ok(inspect(&files))
}

fn rust_files(directory: &Path, found: &mut Vec<PathBuf>) -> io::Result<()> {
    for entry in fs::read_dir(directory)? {
        let path = entry?.path();

        if path.is_dir() {
            rust_files(&path, found)?;
        } else if path.extension().is_some_and(|extension| extension == "rs") {
            found.push(path);
        }
    }

    Ok(())
}

struct Model {
    name: String,
    table: Table,
}

fn inspect(files: &[(PathBuf, String)]) -> Vec<UnscopedUse> {
    let mut uses = Vec::new();
    let mut parsed: Vec<(&Path, Vec<TokenTree>)> = Vec::new();

    for (path, code) in files {
        match code.parse::<TokenStream>() {
            Ok(tokens) => parsed.push((path, tokens.into_iter().collect())),
            Err(error) => uses.push(UnscopedUse {
                file: path.clone(),
                line: error.span().start().line,
                model: String::new(),
                reason: format!("no se puede analizar: {error}"),
            }),
        }
    }

    for model in adopted(&parsed) {
        // Un alias público (`pub use Order as Pedido`) vale en cualquier archivo...
        let mut public = BTreeSet::from([model.name.clone()]);
        while parsed.iter().any(|(_, tokens)| {
            let found = aliases(tokens, &public, true);
            let before = public.len();
            public.extend(found);
            public.len() > before
        }) {}

        for (path, tokens) in &parsed {
            let mut names = public.clone();
            loop {
                let found = aliases(tokens, &names, false);
                let before = names.len();
                names.extend(found);
                if names.len() == before {
                    break;
                }
            }

            let mut scan = Scan {
                model: &model,
                mentioned: mentions(tokens, &names),
                names,
                found: BTreeMap::new(),
            };
            scan.walk(tokens);
            uses.extend(scan.found.into_iter().map(|((line, _), reason)| UnscopedUse {
                file: path.to_path_buf(),
                line,
                model: model.name.clone(),
                reason,
            }));
        }
    }

    uses.sort();
    uses
}

/// Los modelos de cada `belongs_to_tenant!`, con la tabla de su `#[model]`.
fn adopted(files: &[(&Path, Vec<TokenTree>)]) -> Vec<Model> {
    let mut names = BTreeSet::new();
    for (_, tokens) in files {
        adoptions(tokens, &mut names);
    }

    names
        .into_iter()
        .map(|name| {
            let declared = files.iter().find_map(|(_, tokens)| declaration(tokens, &name));
            let (table, key) = declared.unwrap_or_default();

            Model {
                table: Table {
                    name: table.unwrap_or_else(|| name.snake().plural()),
                    key: key.unwrap_or_else(|| "id".to_owned()),
                },
                name,
            }
        })
        .collect()
}

fn adoptions(tokens: &[TokenTree], names: &mut BTreeSet<String>) {
    for (index, token) in tokens.iter().enumerate() {
        let TokenTree::Group(group) = token else {
            continue;
        };
        let inner = trees(group);

        if is_ident_before(tokens, index, 2, "belongs_to_tenant") && is_punct(tokens.get(index - 1), '!') {
            names.extend(inner.first().and_then(ident));
        } else {
            adoptions(&inner, names);
        }
    }
}

/// `(table, key)` de las opciones de `#[model(..)]` de `struct name`, si está en `tokens`.
fn declaration(tokens: &[TokenTree], name: &str) -> Option<(Option<String>, Option<String>)> {
    for (index, token) in tokens.iter().enumerate() {
        if let TokenTree::Group(group) = token
            && let Some(found) = declaration(&trees(group), name)
        {
            return Some(found);
        }

        if ident(token).as_deref() != Some("struct") || tokens.get(index + 1).and_then(ident).as_deref() != Some(name) {
            continue;
        }

        let options = tokens[..index]
            .iter()
            .rev()
            .take_while(|token| !matches!(token, TokenTree::Group(group) if group.delimiter() == Delimiter::Brace))
            .find_map(|token| match token {
                TokenTree::Group(group) if trees(group).first().and_then(ident).as_deref() == Some("model") => {
                    Some(trees(group))
                }
                _ => None,
            });
        let options = options
            .as_deref()
            .and_then(|attribute| match attribute.get(1) {
                Some(TokenTree::Group(options)) => Some(trees(options)),
                _ => None,
            })
            .unwrap_or_default();
        let option = |name: &str| {
            options.windows(3).find_map(|window| match window {
                [key, equals, value] if ident(key).as_deref() == Some(name) && is_punct(Some(equals), '=') => {
                    string(value)
                }
                _ => None,
            })
        };

        return Some((option("table"), option("key")));
    }

    None
}

/// Los otros nombres que un archivo da a `names`: `use .. Order as O` y `type O = Order`.
fn aliases(tokens: &[TokenTree], names: &BTreeSet<String>, only_public: bool) -> BTreeSet<String> {
    let mut found = BTreeSet::new();
    let mut start = 0;

    for (index, token) in tokens.iter().enumerate() {
        if let TokenTree::Group(group) = token {
            found.extend(aliases(&trees(group), names, only_public));
        }

        let word = ident(token);
        if matches!(word.as_deref(), Some("use" | "type")) && index >= start {
            let end = tokens[index..]
                .iter()
                .position(|token| is_punct(Some(token), ';'))
                .map_or(tokens.len(), |length| index + length);
            let is_public = tokens[start..index]
                .iter()
                .rev()
                .take(2)
                .any(|token| ident(token).as_deref() == Some("pub"));

            if is_public || !only_public {
                let statement = &tokens[index + 1..end];

                if word.as_deref() == Some("use") {
                    renamed(statement, names, &mut found);
                } else if let Some(equals) = statement.iter().position(|token| is_punct(Some(token), '='))
                    && statement
                        .last()
                        .and_then(ident)
                        .is_some_and(|last| names.contains(&last))
                    && statement[equals + 1..]
                        .iter()
                        .all(|token| ident(token).is_some() || is_punct(Some(token), ':'))
                {
                    found.extend(statement.first().and_then(ident));
                }
            }
            start = end;
        }
    }

    found
}

fn renamed(tokens: &[TokenTree], names: &BTreeSet<String>, found: &mut BTreeSet<String>) {
    for (index, token) in tokens.iter().enumerate() {
        match token {
            TokenTree::Group(group) => renamed(&trees(group), names, found),
            token
                if ident(token).is_some_and(|name| names.contains(&name))
                    && tokens.get(index + 1).and_then(ident).as_deref() == Some("as") =>
            {
                found.extend(tokens.get(index + 2).and_then(ident).filter(|alias| alias != "_"));
            }
            _ => {}
        }
    }
}

struct Scan<'a> {
    model: &'a Model,
    names: BTreeSet<String>,
    /// Si el archivo nombra el modelo en algún sitio.
    mentioned: bool,
    /// Una por línea y motivo.
    found: BTreeMap<(usize, String), String>,
}

impl Scan<'_> {
    fn report(&mut self, span: Span, reason: impl Into<String>) {
        let reason = reason.into();
        self.found.entry((span.start().line, reason.clone())).or_insert(reason);
    }

    fn walk(&mut self, tokens: &[TokenTree]) {
        for (index, token) in tokens.iter().enumerate() {
            self.function_of_the_model(tokens, index);
            self.unfiltered_relation(tokens, index);

            if let Some(text) = string(token) {
                self.raw_sql(token.span(), &text);
            }

            let TokenTree::Group(group) = token else {
                continue;
            };
            let inner = trees(group);

            // Los comentarios `///` llegan como `#[doc = ".."]`...
            if group.delimiter() == Delimiter::Bracket
                && is_punct(before(tokens, index, 1), '#')
                && inner.first().and_then(ident).as_deref() == Some("doc")
            {
                continue;
            }

            if group.delimiter() == Delimiter::Parenthesis {
                self.call(tokens, index, &inner);
            }

            if group.delimiter() == Delimiter::Brace && self.implements_the_model(&tokens[..index]) {
                let added = self.names.insert("Self".to_owned());
                self.walk(&inner);
                if added {
                    self.names.remove("Self");
                }
            } else {
                self.walk(&inner);
            }
        }
    }

    /// `Order::query`, `<Order>::query` y `<Order as Model>::query`, se llamen o no.
    fn function_of_the_model(&mut self, tokens: &[TokenTree], index: usize) {
        let Some(function) = tokens.get(index).and_then(ident) else {
            return;
        };

        if !UNSCOPED.contains(&function.as_str())
            || !is_punct(before(tokens, index, 1), ':')
            || !is_punct(before(tokens, index, 2), ':')
        {
            return;
        }

        let owner = match before(tokens, index, 3) {
            Some(owner) if is_punct(Some(owner), '>') => {
                let Some(open) = tokens[..index - 3].iter().rposition(|token| is_punct(Some(token), '<')) else {
                    return;
                };

                tokens[open + 1..index - 3]
                    .iter()
                    .take_while(|token| ident(token).as_deref() != Some("as"))
                    .filter_map(ident)
                    .last()
            }
            owner => owner.and_then(ident),
        };

        if owner.is_some_and(|owner| self.names.contains(&owner)) {
            self.report(tokens[index].span(), format!("`{function}` no filtra por inquilino"));
        }
    }

    /// Un campo `#[has_many] orders: HasMany<Order>` cuyo atributo no lleva `Order::in_tenant()`.
    fn unfiltered_relation(&mut self, tokens: &[TokenTree], index: usize) {
        let Some(TokenTree::Group(attribute)) = tokens.get(index) else {
            return;
        };

        if attribute.delimiter() != Delimiter::Bracket || !is_punct(before(tokens, index, 1), '#') {
            return;
        }

        let inner = trees(attribute);
        let is_relation = inner
            .first()
            .and_then(ident)
            .is_some_and(|name| RELATIONS.contains(&name.as_str()));

        if !is_relation || contains(&inner, &["in_tenant"]) {
            return;
        }

        // Tras otros atributos, `pub nombre: Tipo<..>,`...
        let field = tokens[index + 1..]
            .iter()
            .skip_while(|token| !is_punct(Some(token), ':'))
            .take_while({
                let mut depth = 0;
                move |token| {
                    match token {
                        TokenTree::Punct(punct) if punct.as_char() == '<' => depth += 1,
                        TokenTree::Punct(punct) if punct.as_char() == '>' => depth -= 1,
                        _ => {}
                    }

                    depth > 0 || !is_punct(Some(token), ',')
                }
            })
            .cloned()
            .collect::<Vec<_>>();

        if mentions(&field, &self.names) {
            self.report(
                attribute.span(),
                format!("la relación no lleva `filter = {}::in_tenant()`", self.model.name),
            );
        }
    }

    /// Una llamada `nombre(..)` o `nombre::<T>(..)`, con sus argumentos en `inner`.
    fn call(&mut self, tokens: &[TokenTree], index: usize, inner: &[TokenTree]) {
        let Some(function) = called(&tokens[..index]) else {
            return;
        };

        if TAKES_TABLE.contains(&function.as_str())
            && let Some(first) = inner.first()
            && string(first).is_some_and(|text| names_table(&text, &self.model.table.name))
        {
            self.report(
                first.span(),
                format!("`{function}` lee su tabla sin filtrar por inquilino"),
            );
        }

        // `unique(Order::code)` de una validación. `db::exists(Order::scoped()?)` sí filtra...
        if ["exists", "unique"].contains(&function.as_str())
            && inner.first().and_then(ident).is_some()
            && self.starts_with_the_model(inner)
            && !contains(inner, &["scoped", "in_tenant"])
            && !contains(statement_after(&tokens[index..]), &["in_tenant"])
        {
            self.report(
                tokens[index].span(),
                format!("la regla `{function}` no filtra por inquilino"),
            );
        }

        if ["update_values", "update_from"].contains(&function.as_str())
            && assigns_tenant_id(inner)
            && self.concerns_the_model(statement_before(&tokens[..index]))
        {
            self.report(tokens[index].span(), format!("`{function}` cambia `tenant_id`"));
        }
    }

    fn starts_with_the_model(&self, tokens: &[TokenTree]) -> bool {
        // El último segmento con mayúscula: en `crate::models::Order::code`, `Order`...
        tokens
            .iter()
            .take_while(|token| ident(token).is_some() || is_punct(Some(token), ':'))
            .filter_map(ident)
            .any(|name| self.names.contains(&name))
    }

    /// Si la cadena de llamadas nombra el modelo, o parte de una variable que podría ser suya.
    fn concerns_the_model(&self, statement: &[TokenTree]) -> bool {
        if mentions(statement, &self.names) || contains_table(statement, &self.model.table.name) {
            return true;
        }

        let names_a_type = statement
            .iter()
            .filter_map(ident)
            .any(|name| name.chars().next().is_some_and(char::is_uppercase));

        self.mentioned && !names_a_type
    }

    fn raw_sql(&mut self, span: Span, text: &str) {
        let report = is_sql(text).then(|| sql::inspect(text, std::slice::from_ref(&self.model.table)));

        if report.is_some_and(|report| !report.problems.is_empty() || !report.by_key.is_empty()) {
            self.report(span, "el SQL alcanza su tabla sin filtrar por `tenant_id`");
        }
    }

    /// Si `tokens` acaba en `impl Order` o `impl .. for Order`.
    fn implements_the_model(&self, tokens: &[TokenTree]) -> bool {
        let start = tokens
            .iter()
            .rposition(|token| {
                is_punct(Some(token), ';')
                    || matches!(token, TokenTree::Group(group) if group.delimiter() == Delimiter::Brace)
            })
            .map_or(0, |index| index + 1);
        let header = &tokens[start..];
        let Some(start) = header.iter().position(|token| ident(token).as_deref() == Some("impl")) else {
            return false;
        };
        let target = header[start + 1..]
            .iter()
            .take_while(|token| ident(token).as_deref() != Some("where"))
            .filter_map(ident)
            .last();

        target.is_some_and(|name| self.names.contains(&name))
    }
}

/// El nombre de lo que se llama justo después de `tokens`: `tabla`, `x.tabla` o `tabla::<T>`.
fn called(tokens: &[TokenTree]) -> Option<String> {
    if !is_punct(tokens.last(), '>') {
        return tokens.last().and_then(ident);
    }

    let open = tokens.iter().rposition(|token| is_punct(Some(token), '<'))?;

    tokens.get(open.checked_sub(3)?).and_then(ident)
}

fn statement_before(tokens: &[TokenTree]) -> &[TokenTree] {
    let start = tokens.iter().rposition(ends_statement).map_or(0, |index| index + 1);

    &tokens[start..]
}

fn statement_after(tokens: &[TokenTree]) -> &[TokenTree] {
    let end = tokens.iter().position(ends_statement).unwrap_or(tokens.len());

    &tokens[..end]
}

fn ends_statement(token: &TokenTree) -> bool {
    is_punct(Some(token), ';')
        || is_punct(Some(token), ',')
        || matches!(token, TokenTree::Group(group) if group.delimiter() == Delimiter::Brace)
}

/// `tenant_id: ..` o `"tenant_id"` en los valores de un `update_values`.
fn assigns_tenant_id(tokens: &[TokenTree]) -> bool {
    tokens.iter().enumerate().any(|(index, token)| match token {
        TokenTree::Group(group) => assigns_tenant_id(&trees(group)),
        token => {
            (ident(token).as_deref() == Some("tenant_id") && is_punct(tokens.get(index + 1), ':'))
                || (string(token).as_deref() == Some("tenant_id")
                    && tokens
                        .get(index + 1)
                        .is_some_and(|next| is_punct(Some(next), ':') || is_punct(Some(next), ',')))
        }
    })
}

fn is_sql(text: &str) -> bool {
    let words: Vec<String> = text
        .split(|char: char| !(char.is_alphanumeric() || char == '_'))
        .filter(|word| !word.is_empty())
        .map(str::to_lowercase)
        .collect();
    let has = |word: &str| words.iter().any(|found| found == word);

    has("select")
        || match words.first().map(String::as_str) {
            Some("update") => has("set"),
            Some("insert" | "merge") => has("into"),
            Some("delete") => has("from"),
            Some("with" | "truncate" | "copy") => true,
            _ => false,
        }
}

/// `"orders"`, `"orders as o"` o `"public.orders"`.
fn names_table(text: &str, table: &str) -> bool {
    text.split_whitespace()
        .next()
        .and_then(|name| name.rsplit('.').next())
        .is_some_and(|name| name.trim_matches('"') == table)
}

fn contains_table(tokens: &[TokenTree], table: &str) -> bool {
    tokens.iter().any(|token| match token {
        TokenTree::Group(group) => contains_table(&trees(group), table),
        token => string(token).is_some_and(|text| names_table(&text, table)),
    })
}

fn mentions(tokens: &[TokenTree], names: &BTreeSet<String>) -> bool {
    tokens.iter().any(|token| match token {
        TokenTree::Group(group) => mentions(&trees(group), names),
        token => ident(token).is_some_and(|name| names.contains(&name)),
    })
}

fn contains(tokens: &[TokenTree], words: &[&str]) -> bool {
    tokens.iter().any(|token| match token {
        TokenTree::Group(group) => contains(&trees(group), words),
        token => ident(token).is_some_and(|name| words.contains(&name.as_str())),
    })
}

fn trees(group: &Group) -> Vec<TokenTree> {
    group.stream().into_iter().collect()
}

fn before(tokens: &[TokenTree], index: usize, distance: usize) -> Option<&TokenTree> {
    tokens.get(index.checked_sub(distance)?)
}

fn is_ident_before(tokens: &[TokenTree], index: usize, distance: usize, name: &str) -> bool {
    before(tokens, index, distance).and_then(ident).as_deref() == Some(name)
}

fn is_punct(token: Option<&TokenTree>, char: char) -> bool {
    matches!(token, Some(TokenTree::Punct(punct)) if punct.as_char() == char)
}

fn ident(token: &TokenTree) -> Option<String> {
    match token {
        TokenTree::Ident(ident) => Some(ident.to_string().trim_start_matches("r#").to_owned()),
        _ => None,
    }
}

/// El contenido de un literal de texto, normal o `r"..."`.
fn string(token: &TokenTree) -> Option<String> {
    let TokenTree::Literal(literal) = token else {
        return None;
    };
    let text = literal.to_string();

    if let Some(raw) = text.strip_prefix('r') {
        return Some(raw.trim_matches('#').trim_matches('"').to_owned());
    }

    // Para buscar tablas y SQL basta con los escapes que pueden partir una palabra...
    let text = text.strip_prefix('"')?.strip_suffix('"')?;
    let mut unescaped = String::new();
    let mut chars = text.chars().peekable();
    while let Some(char) = chars.next() {
        match (char, chars.peek()) {
            ('\\', Some('n' | 'r' | 't')) => {
                chars.next();
                unescaped.push('\n');
            }
            ('\\', Some('\n')) => while chars.next_if(|char| char.is_whitespace()).is_some() {},
            ('\\', Some(_)) => unescaped.extend(chars.next()),
            _ => unescaped.push(char),
        }
    }

    Some(unescaped)
}
