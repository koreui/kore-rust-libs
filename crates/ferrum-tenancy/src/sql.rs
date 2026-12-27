//! Decide si una consulta puede alcanzar filas de otro inquilino mirando sólo su SQL.
//!
//! No es un analizador completo de PostgreSQL. Entiende bloques, tablas, alias y condiciones, y ante
//! una forma que no reconoce sobre una tabla de inquilino da la consulta por insegura.

use std::iter::Peekable;
use std::str::Chars;

use crate::guard::Write;

const TENANT_ID: &str = "tenant_id";

#[derive(Clone, Debug)]
pub struct Table {
    pub name: String,
    pub key: String,
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum Problem {
    #[error(
        "la consulta alcanza «{table}» sin filtrar por inquilino: parte de `scoped()`, o usa `ferrum_tenancy::central` si es para todos"
    )]
    Unscoped { table: String },
    #[error(
        "escribe en «{table}» por su clave sin comprobar de quién es la fila: parte de `scoped()`, o llama a `ferrum_tenancy::updating` y `deleting` desde los hooks del modelo"
    )]
    ByKey { table: String, write: Write },
    #[error(
        "cambia `tenant_id` en «{table}»: una fila no pasa de un inquilino a otro fuera de `ferrum_tenancy::central`"
    )]
    MovesTenant { table: String },
    #[error("el conflicto del upsert en «{table}» puede ser con la fila de otro inquilino: usa `upsert_scoped`")]
    ForeignConflict { table: String },
}

impl Problem {
    pub fn table(&self) -> &str {
        match self {
            Self::Unscoped { table }
            | Self::ByKey { table, .. }
            | Self::MovesTenant { table }
            | Self::ForeignConflict { table } => table,
        }
    }
}

#[derive(Debug, Default)]
pub struct Report {
    pub problems: Vec<Problem>,
    /// Escrituras de una fila por su clave: seguras sólo si antes pasó por los hooks del modelo.
    pub by_key: Vec<(String, Write)>,
}

pub fn inspect(sql: &str, tables: &[Table]) -> Report {
    let mut inspector = Inspector {
        tables,
        report: Report::default(),
    };
    let tokens = lex(&mut sql.chars().peekable());

    for statement in tokens.split(|token| token.is_symbol(';')) {
        inspector.query(statement, &[], true);
    }

    inspector.report
}

#[derive(Clone, Debug, PartialEq)]
enum Token {
    /// Sin comillas y en minúsculas: puede ser una palabra clave.
    Word(String),
    Quoted(String),
    Literal(String),
    Placeholder,
    Group(Vec<Token>),
    Symbol(char),
}

impl Token {
    fn is(&self, word: &str) -> bool {
        matches!(self, Self::Word(found) if found == word)
    }

    fn is_symbol(&self, symbol: char) -> bool {
        matches!(self, Self::Symbol(found) if *found == symbol)
    }

    fn name(&self) -> Option<&str> {
        match self {
            Self::Word(name) | Self::Quoted(name) => Some(name),
            _ => None,
        }
    }

    /// Una consulta entre paréntesis, y no una expresión.
    fn as_query(&self) -> Option<&[Self]> {
        match self {
            Self::Group(tokens) if starts_query(tokens) => Some(tokens),
            _ => None,
        }
    }
}

fn starts_query(tokens: &[Token]) -> bool {
    match tokens.first() {
        Some(Token::Word(word)) => [
            "select", "with", "values", "insert", "update", "delete", "merge", "table",
        ]
        .contains(&word.as_str()),
        // `(select ..) union (select ..)`...
        Some(Token::Group(inner)) => starts_query(inner),
        _ => false,
    }
}

fn lex(chars: &mut Peekable<Chars<'_>>) -> Vec<Token> {
    let mut tokens = Vec::new();

    while let Some(char) = chars.next() {
        let next = chars.peek().copied();
        let token = match char {
            ')' => break,
            '(' => Token::Group(lex(chars)),
            '"' => Token::Quoted(until_quote(chars, '"', false)),
            '\'' => Token::Literal(until_quote(chars, '\'', false)),
            '-' if next == Some('-') => {
                chars.by_ref().take_while(|char| *char != '\n').for_each(drop);
                continue;
            }
            '/' if next == Some('*') => {
                skip_comment(chars);
                continue;
            }
            // `{valor}` de `db::query!`, que sólo ve el análisis del código fuente...
            '{' => {
                chars.by_ref().take_while(|char| *char != '}').for_each(drop);
                Token::Placeholder
            }
            '?' => Token::Placeholder,
            '$' if next.is_some_and(|char| char.is_ascii_digit()) => {
                while chars.next_if(char::is_ascii_digit).is_some() {}
                Token::Placeholder
            }
            '$' => Token::Literal(dollar_quoted(chars)),
            char if char.is_ascii_digit() => {
                let mut number = char.to_string();
                while let Some(digit) = chars.next_if(|char| char.is_ascii_alphanumeric() || *char == '.') {
                    number.push(digit);
                }
                Token::Literal(number)
            }
            char if char.is_alphabetic() || char == '_' => {
                let mut word = char.to_string();
                while let Some(letter) = chars.next_if(|char| char.is_alphanumeric() || "_$".contains(*char)) {
                    word.push(letter);
                }
                let word = word.to_lowercase();

                match (word.as_str(), chars.next_if_eq(&'\'')) {
                    ("e", Some(_)) => Token::Literal(until_quote(chars, '\'', true)),
                    (_, Some(_)) => Token::Literal(until_quote(chars, '\'', false)),
                    _ => Token::Word(word),
                }
            }
            char if char.is_whitespace() => continue,
            char => Token::Symbol(char),
        };
        tokens.push(token);
    }

    tokens
}

fn until_quote(chars: &mut Peekable<Chars<'_>>, quote: char, escapes: bool) -> String {
    let mut text = String::new();

    while let Some(char) = chars.next() {
        if char == '\\' && escapes {
            text.extend(chars.next());
        } else if char != quote {
            text.push(char);
        } else if chars.next_if_eq(&quote).is_some() {
            text.push(quote);
        } else {
            break;
        }
    }

    text
}

fn skip_comment(chars: &mut Peekable<Chars<'_>>) {
    chars.next();
    let mut depth = 1;

    while depth > 0 {
        match (chars.next(), chars.peek()) {
            (Some('*'), Some('/')) => {
                chars.next();
                depth -= 1;
            }
            (Some('/'), Some('*')) => {
                chars.next();
                depth += 1;
            }
            (Some(_), _) => {}
            (None, _) => break,
        }
    }
}

fn dollar_quoted(chars: &mut Peekable<Chars<'_>>) -> String {
    let tag: String = chars.by_ref().take_while(|char| *char != '$').collect();
    let end = format!("${tag}$");
    let mut text = String::new();

    for char in chars.by_ref() {
        text.push(char);
        if text.ends_with(&end) {
            text.truncate(text.len() - end.len());
            break;
        }
    }

    text
}

#[derive(Clone, Copy, PartialEq)]
enum Verb {
    Select,
    Insert,
    Update,
    Delete,
    /// `truncate`, `merge` y `copy`: no llevan un filtro que se pueda comprobar.
    Whole,
}

#[derive(Clone, Copy, PartialEq)]
enum Clause {
    Start,
    Projection,
    Source,
    /// La condición de la última tabla unida.
    On,
    Where,
    Set,
    Conflict,
    ConflictSet,
    Other,
}

#[derive(Clone, Copy, PartialEq)]
enum Join {
    Inner,
    Left,
    /// `right` y `full`: su `on` no quita filas de la tabla unida.
    Preserved,
}

/// Una tabla o subconsulta de un bloque.
struct Source {
    table: Option<String>,
    alias: String,
    join: Join,
    on: Vec<Token>,
    verb: Verb,
}

/// Lo que dice un bloque `select`, `insert`, `update` o `delete`, sin sus subconsultas.
#[derive(Default)]
struct Block {
    sources: Vec<Source>,
    projection: Vec<Token>,
    filter: Vec<Token>,
    set: Vec<Token>,
    inserted: Option<Vec<Token>>,
    conflict: Vec<Token>,
    overwrites: bool,
}

const RESERVED: &[&str] = &[
    "on",
    "using",
    "where",
    "join",
    "inner",
    "left",
    "right",
    "full",
    "cross",
    "natural",
    "group",
    "order",
    "having",
    "limit",
    "offset",
    "for",
    "returning",
    "set",
    "values",
    "select",
    "default",
    "window",
    "fetch",
    "tablesample",
    "overriding",
    "from",
    "to",
    "with",
    "restart",
    "continue",
    "cascade",
    "restrict",
    "when",
];

struct Inspector<'a> {
    tables: &'a [Table],
    report: Report,
}

impl Inspector<'_> {
    /// `outer` son las tablas ya filtradas de las consultas que envuelven a ésta.
    fn query(&mut self, tokens: &[Token], outer: &[String], root: bool) {
        let members: Vec<&[Token]> = tokens
            .split(|token| ["union", "intersect", "except"].iter().any(|word| token.is(word)))
            .collect();
        let root = root && members.len() == 1;

        for member in members {
            self.block(member, outer, root);
        }
    }

    fn block(&mut self, tokens: &[Token], outer: &[String], root: bool) {
        let tokens = flattened(tokens);
        let block = read(&tokens);
        let filtered = self.filtered(&block, outer);

        for (index, source) in block.sources.iter().enumerate() {
            let Some(table) = source
                .table
                .as_ref()
                .and_then(|name| self.tables.iter().find(|table| table.name == *name))
            else {
                continue;
            };

            self.source(&block, source, table.clone(), filtered[index], root);
        }

        let mut inner = outer.to_vec();
        inner.extend(
            block
                .sources
                .iter()
                .zip(&filtered)
                .filter(|(_, filtered)| **filtered)
                .map(|(source, _)| source.alias.clone()),
        );
        self.nested(&tokens, &inner);
    }

    fn nested(&mut self, tokens: &[Token], outer: &[String]) {
        for token in tokens {
            if let Some(query) = token.as_query() {
                self.query(query, outer, false);
            } else if let Token::Group(tokens) = token {
                self.nested(tokens, outer);
            }
        }
    }

    fn source(&mut self, block: &Block, source: &Source, table: Table, filtered: bool, root: bool) {
        let Table { name: table, key } = table;

        match source.verb {
            Verb::Select => {
                // Un modelo pide sus columnas por su nombre, y `TenantId` comprueba cada fila que
                // lee. Un `*` o un `count` no pasan por él...
                let checked_on_read = root
                    && selects_tenant_id(&block.projection, &source.alias)
                    && !block.projection.iter().any(|token| token.is_symbol('*'));

                if !filtered && !checked_on_read {
                    self.report.problems.push(Problem::Unscoped { table });
                }
            }
            Verb::Insert => {
                let has_tenant = |tokens: &[Token]| tokens.iter().any(|token| token.name() == Some(TENANT_ID));

                if !block.inserted.as_deref().is_some_and(has_tenant) {
                    self.report.problems.push(Problem::Unscoped { table });
                } else if block.overwrites && !has_tenant(&block.conflict) {
                    self.report.problems.push(Problem::ForeignConflict { table });
                }
            }
            Verb::Update | Verb::Delete => {
                if source.verb == Verb::Update && assigns_tenant_id(&block.set) {
                    self.report.problems.push(Problem::MovesTenant { table });
                } else if !filtered && !picks_filtered_keys(&block.filter, source, &key) {
                    let write = match source.verb {
                        Verb::Update => Write::Update,
                        _ => Write::Delete,
                    };

                    if picks_one_key(&block.filter, source, &key) {
                        self.report.by_key.push((table, write));
                    } else {
                        self.report.problems.push(Problem::Unscoped { table });
                    }
                }
            }
            Verb::Whole => self.report.problems.push(Problem::Unscoped { table }),
        }
    }

    /// Qué tablas del bloque sólo dan filas de un inquilino.
    fn filtered(&self, block: &Block, outer: &[String]) -> Vec<bool> {
        let filter = conjuncts(&block.filter);

        if filter.iter().any(|condition| is_false(condition)) {
            return vec![true; block.sources.len()];
        }

        let is_tenant = |source: &Source| {
            self.tables
                .iter()
                .any(|table| source.table.as_ref() == Some(&table.name))
        };
        let only_tenant = match block.sources.iter().filter(|source| is_tenant(source)).count() {
            1 => block.sources.iter().position(is_tenant),
            _ => None,
        };
        let index_of = |qualifier: Option<&str>| match qualifier {
            Some(alias) => block.sources.iter().position(|source| source.alias == alias),
            None if block.sources.len() == 1 => Some(0),
            // Sin calificar entre varias tablas, PostgreSQL sólo la acepta si es de una de ellas...
            None => only_tenant,
        };

        let mut filtered = vec![false; block.sources.len()];
        let mut links = Vec::new();
        let mut learn = |condition: &[Token], applies: &dyn Fn(usize) -> bool| {
            let Some((left, right)) = equality(condition) else {
                return;
            };

            for (side, other) in [(&left, &right), (&right, &left)] {
                let Side::TenantId(qualifier) = side else {
                    continue;
                };
                let Some(index) = index_of(qualifier.as_deref()).filter(|index| applies(*index)) else {
                    continue;
                };

                match other {
                    Side::Value => filtered[index] = true,
                    Side::TenantId(Some(alias)) => match index_of(Some(alias)) {
                        Some(other) => links.push((index, other)),
                        None if outer.contains(alias) => filtered[index] = true,
                        None => {}
                    },
                    Side::TenantId(None) => {}
                }
            }
        };

        for condition in &filter {
            learn(condition, &|_| true);
        }
        for (joined, source) in block.sources.iter().enumerate() {
            for condition in conjuncts(&source.on) {
                learn(condition, &|index| match source.join {
                    Join::Inner => true,
                    Join::Left => index == joined,
                    Join::Preserved => false,
                });
            }
        }

        // `lines.tenant_id = orders.tenant_id` filtra `lines` si `orders` ya lo está...
        while let Some((index, _)) = links
            .iter()
            .find(|(index, other)| !filtered[*index] && filtered[*other])
        {
            filtered[*index] = true;
        }

        filtered
    }
}

/// `from (a join b on ..)` como `from a join b on ..`.
fn flattened(tokens: &[Token]) -> Vec<Token> {
    let mut flat: Vec<Token> = Vec::with_capacity(tokens.len());

    for token in tokens {
        let after_source = flat.last().is_some_and(|last| last.is("from") || last.is("join"));

        match token {
            Token::Group(inner) if after_source && !starts_query(inner) => flat.extend(flattened(inner)),
            token => flat.push(token.clone()),
        }
    }

    flat
}

fn read(tokens: &[Token]) -> Block {
    let mut block = Block::default();
    let mut verb = Verb::Select;
    let mut clause = Clause::Start;
    let mut join = Join::Inner;
    let mut index = 0;

    while let Some(token) = tokens.get(index) {
        let next = tokens.get(index + 1);
        let word = match token {
            Token::Word(word) => word.as_str(),
            _ => "",
        };
        let start = clause == Clause::Start;
        index += 1;

        match word {
            "select" => (verb, clause) = (Verb::Select, Clause::Projection),
            "insert" if start => verb = Verb::Insert,
            "delete" if start => verb = Verb::Delete,
            "merge" if start => verb = Verb::Whole,
            "truncate" | "copy" | "update" if start => {
                verb = if word == "update" { Verb::Update } else { Verb::Whole };
                clause = Clause::Source;
                index = block.source(tokens, index, verb, Join::Inner);
            }
            "into" if start => {
                clause = Clause::Other;
                index = block.source(tokens, index, verb, Join::Inner);
                if let Some(Token::Group(columns)) = tokens.get(index) {
                    block.inserted = Some(columns.clone());
                }
            }
            // `a is distinct from b` es un operador...
            "from" if index >= 3 && tokens[index - 2].is("distinct") && is_or_not(&tokens[index - 3]) => {
                block.collect(clause, token);
            }
            "from" => {
                let target = verb == Verb::Delete && start;
                clause = Clause::Source;
                index = block.source(
                    tokens,
                    index,
                    if target { Verb::Delete } else { Verb::Select },
                    Join::Inner,
                );
            }
            "using" if matches!(clause, Clause::Source) => {
                if !matches!(next, Some(Token::Group(inner)) if !starts_query(inner)) {
                    index = block.source(tokens, index, Verb::Select, Join::Inner);
                }
            }
            "left" if clause != Clause::Projection => join = Join::Left,
            "right" | "full" if clause != Clause::Projection => join = Join::Preserved,
            "join" => {
                clause = Clause::Source;
                index = block.source(tokens, index, Verb::Select, join);
                join = Join::Inner;
            }
            "on" if next.is_some_and(|next| next.is("conflict")) => {
                clause = Clause::Conflict;
                index += 1;
            }
            "on" if matches!(clause, Clause::Source | Clause::On) => clause = Clause::On,
            "do" if clause == Clause::Conflict => {
                block.overwrites = next.is_some_and(|next| next.is("update"));
                clause = Clause::ConflictSet;
            }
            "where" => {
                clause = match clause {
                    Clause::Conflict | Clause::ConflictSet => Clause::Other,
                    _ => Clause::Where,
                }
            }
            "set" if clause == Clause::Source => clause = Clause::Set,
            "group" | "order" | "having" | "limit" | "offset" | "returning" | "window" | "fetch" | "for" => {
                clause = Clause::Other;
            }
            _ if clause == Clause::Source && token.is_symbol(',') => {
                let kind = if verb == Verb::Whole { Verb::Whole } else { Verb::Select };
                index = block.source(tokens, index, kind, Join::Inner);
            }
            _ => block.collect(clause, token),
        }
    }

    block
}

fn is_or_not(token: &Token) -> bool {
    token.is("is") || token.is("not")
}

impl Block {
    /// Lee la tabla que empieza en `index` y devuelve por dónde seguir.
    fn source(&mut self, tokens: &[Token], mut index: usize, verb: Verb, join: Join) -> usize {
        let word_at = |index: usize| match tokens.get(index) {
            Some(Token::Word(word)) => word.as_str(),
            _ => "",
        };

        while ["only", "lateral", "table"].contains(&word_at(index)) {
            index += 1;
        }

        let mut table = None;
        match tokens.get(index) {
            Some(Token::Group(_)) => index += 1,
            Some(token) => {
                table = token.name().map(str::to_owned);
                index += 1;
                // Con esquema delante, la tabla es lo último...
                while tokens.get(index).is_some_and(|token| token.is_symbol('.')) {
                    table = tokens.get(index + 1).and_then(Token::name).map(str::to_owned);
                    index += 2;
                }
            }
            None => {}
        }

        let explicit = word_at(index) == "as";
        if explicit {
            index += 1;
        }
        let alias = match tokens.get(index) {
            Some(Token::Word(word)) if !explicit && RESERVED.contains(&word.as_str()) => None,
            Some(token) => token.name(),
            None => None,
        };
        if alias.is_some() {
            index += 1;
        }

        self.sources.push(Source {
            alias: alias.or(table.as_deref()).unwrap_or_default().to_owned(),
            table,
            join,
            on: Vec::new(),
            verb,
        });

        index
    }

    fn collect(&mut self, clause: Clause, token: &Token) {
        let tokens = match clause {
            Clause::Projection => &mut self.projection,
            Clause::Where => &mut self.filter,
            Clause::Set => &mut self.set,
            Clause::Conflict => {
                if let Token::Group(columns) = token {
                    self.conflict.extend_from_slice(columns);
                }
                return;
            }
            Clause::On => match self.sources.last_mut() {
                Some(source) => &mut source.on,
                None => return,
            },
            Clause::Start | Clause::Source | Clause::ConflictSet | Clause::Other => return,
        };
        tokens.push(token.clone());
    }
}

/// Las condiciones que se cumplen todas a la vez. Con un `or` suelto, ninguna es segura.
fn conjuncts(tokens: &[Token]) -> Vec<&[Token]> {
    if tokens.iter().any(|token| token.is("or")) {
        return Vec::new();
    }

    tokens
        .split(|token| token.is("and"))
        .flat_map(|condition| match condition {
            [Token::Group(inner)] if !starts_query(inner) => conjuncts(inner),
            condition => vec![condition],
        })
        .collect()
}

/// `0 = 1`, que es como el framework escribe una condición vacía.
fn is_false(condition: &[Token]) -> bool {
    match condition {
        [Token::Literal(left), equals, Token::Literal(right)] => equals.is_symbol('=') && left != right,
        [token] => token.is("false"),
        _ => false,
    }
}

enum Side {
    TenantId(Option<String>),
    Value,
}

fn equality(condition: &[Token]) -> Option<(Side, Side)> {
    let mut sides = condition.split(|token| token.is_symbol('='));
    let (left, right) = (side(sides.next()?)?, side(sides.next()?)?);

    sides.next().is_none().then_some((left, right))
}

fn side(tokens: &[Token]) -> Option<Side> {
    if let Some((qualifier, TENANT_ID)) = column(tokens) {
        return Some(Side::TenantId(qualifier.map(str::to_owned)));
    }

    is_value(tokens).then_some(Side::Value)
}

/// Un valor, con o sin `::tipo`.
fn is_value(tokens: &[Token]) -> bool {
    match tokens {
        [Token::Placeholder | Token::Literal(_)] => true,
        [Token::Placeholder | Token::Literal(_), first, second, Token::Word(_)] => {
            first.is_symbol(':') && second.is_symbol(':')
        }
        _ => false,
    }
}

/// `columna`, `tabla.columna` o `esquema.tabla.columna`.
fn column(tokens: &[Token]) -> Option<(Option<&str>, &str)> {
    match tokens {
        [name] => Some((None, name.name()?)),
        [.., table, dot, name] if dot.is_symbol('.') => Some((Some(table.name()?), name.name()?)),
        _ => None,
    }
}

fn selects_tenant_id(projection: &[Token], alias: &str) -> bool {
    projection
        .split(|token| token.is_symbol(','))
        .any(|selected| column(selected) == Some((Some(alias), TENANT_ID)))
}

fn assigns_tenant_id(set: &[Token]) -> bool {
    set.split(|token| token.is_symbol(',')).any(|assignment| {
        assignment
            .split(|token| token.is_symbol('='))
            .next()
            .is_some_and(|target| match target {
                [Token::Group(columns)] => columns.iter().any(|token| token.name() == Some(TENANT_ID)),
                target => matches!(column(target), Some((_, TENANT_ID))),
            })
    })
}

fn is_key(tokens: &[Token], source: &Source, key: &str) -> bool {
    column(tokens)
        .is_some_and(|(qualifier, name)| name == key && qualifier.is_none_or(|qualifier| qualifier == source.alias))
}

fn picks_one_key(filter: &[Token], source: &Source, key: &str) -> bool {
    conjuncts(filter).into_iter().any(|condition| {
        let mut sides = condition.split(|token| token.is_symbol('='));

        matches!(
            (sides.next(), sides.next(), sides.next()),
            (Some(column), Some(value), None) if is_key(column, source, key) && is_value(value)
        )
    })
}

/// `id in (select laravel_key from (..) as laravel_keys)`: así escribe el framework un `delete` o un
/// `update` con orden, límite o uniones. La consulta de dentro se comprueba aparte.
fn picks_filtered_keys(filter: &[Token], source: &Source, key: &str) -> bool {
    conjuncts(filter).into_iter().any(|condition| match condition {
        [column @ .., operator, subquery] => {
            operator.is("in")
                && is_key(column, source, key)
                && subquery.as_query().is_some_and(|query| {
                    read(query)
                        .sources
                        .iter()
                        .any(|source| source.table.is_none() && source.alias == "laravel_keys")
                })
        }
        _ => false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tables() -> Vec<Table> {
        ["orders", "order_lines"]
            .map(|name| Table {
                name: name.to_owned(),
                key: "id".to_owned(),
            })
            .to_vec()
    }

    #[test]
    fn filtered_queries_are_accepted() {
        for sql in [
            r#"select * from "orders" where "orders"."tenant_id" = $1"#,
            r#"select count(*) as "aggregate" from "orders" where "orders"."tenant_id" = $1 and ("code" = $2 or "total" > $3)"#,
            r#"select "orders"."code" from "orders" where 0 = 1"#,
            "SELECT o.code FROM public.orders AS o WHERE o.tenant_id = $1::text -- from orders",
            "select code from orders where (tenant_id = 'acme' and total > 1) and code is distinct from $2",
            "select l.sku from orders o join order_lines l on l.tenant_id = o.tenant_id and l.order_id = o.id where o.tenant_id = $1",
            "select u.id, (select count(*) from orders where orders.user_id = u.id and orders.tenant_id = $1) from users u",
            "select o.id from orders o where o.tenant_id = $1 and exists (select 1 from order_lines l where l.tenant_id = o.tenant_id)",
            "select u.id from users u left join orders o on o.user_id = u.id and o.tenant_id = $1",
            "select code from users join orders on orders.user_id = users.id where tenant_id = $1",
            "(select code from orders where tenant_id = $1) union all (select code from orders where tenant_id = $2)",
            "with mine as (select * from orders where tenant_id = $1) select count(*) from mine",
            r#"select "orders"."id", "orders"."tenant_id" from "orders" where "orders"."id" = $1 limit 1"#,
            "update orders set total = $1 where tenant_id = $2",
            "delete from orders where tenant_id = $1",
            r#"delete from "orders" where "orders"."id" in (select "laravel_key" from (select "orders"."id" as "laravel_key" from "orders" where "orders"."tenant_id" = $1 limit 1) as "laravel_keys")"#,
            "insert into orders (tenant_id, code) values ($1, $2) on conflict (tenant_id, code) do update set total = excluded.total",
            "insert into orders (tenant_id, code) values ($1, $2) on conflict do nothing",
            "select 'from orders', $$ from orders $$ /* from orders */",
            "create index orders_code on orders (code)",
            "alter table orders add column note text",
            "select extract(year from created_at) from users",
            "select * from orders_archive",
        ] {
            let report = inspect(sql, &tables());

            assert_eq!(report.problems, [], "{sql}");
            assert_eq!(report.by_key, [], "{sql}");
        }
    }

    #[test]
    fn unfiltered_queries_are_rejected() {
        for sql in [
            r#"select count(*) as "aggregate" from "orders""#,
            r#"select * from "orders" where "orders"."id" = $1"#,
            r#"select "orders"."code" from "orders""#,
            "select code from orders where tenant_id = $1 or total > 1",
            "select code from orders where not (tenant_id = $1)",
            "select code from orders where tenant_id <> $1",
            "select code from orders where tenant_id = tenant_id",
            "select code from orders o where total = (select 1 where $1 = 'tenant_id')",
            "select l.sku from orders o join order_lines l on l.order_id = o.id where o.tenant_id = $1",
            "select l.sku from orders o join order_lines l on l.tenant_id = o.tenant_id",
            "select o.code from orders o left join users u on o.tenant_id = $1",
            "select o.code from users u right join orders o on o.tenant_id = $1",
            "select a.code from users u, orders a",
            "select code from (users join orders on true)",
            "select u.id, (select count(*) from orders where orders.user_id = u.id) from users u",
            "select u.id from users u where exists (select orders.tenant_id from orders)",
            "(select code from orders) union all (select code from orders where tenant_id = $1)",
            "with mine as (select * from orders) select count(*) from mine",
            "select 1; select code from orders",
            "update orders set total = $1",
            "update orders set tenant_id = $1 where tenant_id = $2",
            "update users set total = o.total from orders o where o.user_id = users.id",
            "delete from orders where code = $1",
            "delete from orders where id in (select id from orders where total > 1 and tenant_id = $1)",
            "delete from users using orders where orders.user_id = users.id",
            "insert into orders (code) values ($1)",
            "insert into orders values ($1)",
            "insert into orders (id, tenant_id) values ($1, $2) on conflict (id) do update set tenant_id = excluded.tenant_id",
            "insert into archive (code) select code from orders",
            "truncate table orders",
            "copy orders to stdout",
            "merge into orders using changes on changes.id = orders.id when matched then delete",
        ] {
            assert!(!inspect(sql, &tables()).problems.is_empty(), "{sql}");
        }
    }

    #[test]
    fn writes_by_key_are_left_to_the_hooks() {
        for (sql, write) in [
            (
                r#"update "orders" set "total" = $1 where "orders"."id" = $2"#,
                Write::Update,
            ),
            (r#"delete from "orders" where "orders"."id" = $1"#, Write::Delete),
        ] {
            let report = inspect(sql, &tables());

            assert_eq!(report.problems, []);
            assert_eq!(report.by_key, [("orders".to_owned(), write)]);
        }
    }
}
