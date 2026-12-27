use ferrum_mx::{Mx, MxPostalCode, MxProvider, MxState, PostalCode, is_well_formed, lookup};
use laravel::Application;
use laravel::foundation::ApplicationBuilder;
use laravel::http::client;
use laravel::model::{create, update};
use laravel::testing::prelude::*;

const FIXTURE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/sepomex-sample.txt");
/// Las 20 filas del fixture, menos la repetida.
const SETTLEMENTS: u64 = 19;

fn configure() -> ApplicationBuilder {
    Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_envs([
            ("APP_LOCALE", "es"),
            ("APP_FALLBACK_LOCALE", "es"),
            ("CACHE_STORE", "memory"),
            ("MX_ENABLED", "true"),
        ])
        .with_providers(|providers| {
            providers.add(MxProvider);
        })
        .with_seeders(|seeders, _| {
            seeders.discover("ferrum_mx");
        })
        .refresh_database()
}

fn with_mx() -> Application {
    configure().create()
}

fn without_mx() -> Application {
    configure().with_env("MX_ENABLED", "false").create()
}

async fn settlement(postal_code: &str, settlement: &str, kind: &str) -> laravel::Result<MxPostalCode> {
    create!(MxPostalCode {
        postal_code,
        settlement,
        settlement_type: kind,
        municipality: "Álvaro Obregón",
        city: "Ciudad de México",
        state_code: "09",
    })
    .await
}

async fn catalog() -> laravel::Result<()> {
    MxState::seed().await?;
    settlement("01000", "San Ángel", "Colonia").await?;
    settlement("01000", "Axotla", "Pueblo").await?;
    settlement("01000", "Ánimas", "Barrio").await?;

    Ok(())
}

async fn import(app: &Application) {
    app.command_args(["mx:sepomex:import", FIXTURE])
        .await
        .assert_successful()
        .assert_error_output_contains("19 asentamiento(s), 1 repetido(s), 0 línea(s) saltada(s)");
}

/// Importa `contents` desde un archivo y comprueba que se rechaza sin escribir nada.
async fn refused(app: &Application, contents: impl AsRef<[u8]>, message: &str) -> laravel::Result<()> {
    let file = tempfile::NamedTempFile::new()?;
    std::fs::write(file.path(), contents)?;

    app.command_args(["mx:sepomex:import", &file.path().to_string_lossy()])
        .await
        .assert_failed()
        .assert_error_output_contains(message);
    assert_eq!(MxPostalCode::query().count().await?, 0, "{message}");

    Ok(())
}

fn fixture_in_utf8() -> laravel::Result<String> {
    Ok(std::fs::read(FIXTURE)?.into_iter().map(char::from).collect())
}

async fn named(settlement: &str) -> laravel::Result<MxPostalCode> {
    MxPostalCode::query()
        .filter(MxPostalCode::settlement.eq(settlement))
        .first_or_fail()
        .await
}

#[laravel::test(app = without_mx)]
async fn turned_off_there_are_tables_but_no_command(app: Application) -> laravel::Result<()> {
    catalog().await?;

    assert!(!app.config().section::<Mx>().enabled);
    app.command("list").await.assert_output_missing("mx:sepomex:import");

    Ok(())
}

#[laravel::test(app = with_mx)]
async fn a_postal_code_lists_its_settlements(app: Application) -> laravel::Result<()> {
    catalog().await?;
    app.command("list").await.assert_output_contains("mx:sepomex:import");

    let found = lookup("01000").await?.expect("el código existe");

    assert_eq!(
        serde_json::to_value(&found)?,
        json!({
            "postal_code": "01000",
            "state": { "code": "09", "name": "Ciudad de México" },
            "municipality": "Álvaro Obregón",
            "city": "Ciudad de México",
            "settlements": [
                { "name": "Ánimas", "type": "Barrio" },
                { "name": "Axotla", "type": "Pueblo" },
                { "name": "San Ángel", "type": "Colonia" },
            ],
        })
    );
    assert_eq!(
        serde_json::from_value::<PostalCode>(serde_json::to_value(&found)?)?,
        found
    );

    Ok(())
}

#[laravel::test(app = with_mx)]
async fn malformed_codes_are_not_looked_up(_app: Application) -> laravel::Result<()> {
    for code in ["", "1000", "abcde", "010000", "٠١٠٠٠"] {
        assert!(!is_well_formed(code), "{code}");
        assert_eq!(lookup(code).await?, None);
    }

    Ok(())
}

#[laravel::test(app = with_mx)]
async fn lookups_are_cached_including_the_ones_that_find_nothing(_app: Application) -> laravel::Result<()> {
    catalog().await?;

    assert!(lookup("01000").await?.is_some());
    assert!(lookup("88888").await?.is_none());

    MxPostalCode::query().delete().await?;
    settlement("88888", "Centro", "Colonia").await?;

    assert_eq!(lookup("01000").await?.expect("en caché").settlements.len(), 3);
    assert!(lookup("88888").await?.is_none());

    Ok(())
}

#[laravel::test(app = with_mx)]
async fn an_import_is_visible_at_once(app: Application) -> laravel::Result<()> {
    catalog().await?;

    assert_eq!(lookup("01000").await?.expect("existe").settlements.len(), 3);
    assert!(lookup("44100").await?.is_none());

    import(&app).await;

    // San Ángel ya estaba; San Ángel Inn y Tlacopac son nuevos...
    assert_eq!(lookup("01000").await?.expect("existe").settlements.len(), 5);
    assert_eq!(lookup("44100").await?.expect("importado").municipality, "Guadalajara");

    Ok(())
}

#[laravel::test(app = with_mx)]
async fn the_states_are_seeded_once_with_their_sat_code(app: Application) -> laravel::Result<()> {
    for _ in 0..2 {
        app.command("db:seed mx_states").await.assert_successful();
    }

    let states = MxState::query().order_by(MxState::code.asc()).get().await?;

    assert_eq!(states.len(), 32);
    assert!(states.iter().all(|state| state.code.len() == 2));
    assert_eq!(
        (states[0].code.as_str(), states[0].name.as_str()),
        ("01", "Aguascalientes")
    );
    assert_eq!(states[27].abbreviation, "TAMPS");
    assert_eq!(
        (states[31].code.as_str(), states[31].name.as_str()),
        ("32", "Zacatecas")
    );

    Ok(())
}

#[laravel::test(app = with_mx)]
async fn the_official_file_is_imported_clean(app: Application) -> laravel::Result<()> {
    import(&app).await;

    assert_eq!(MxState::query().count().await?, 32);
    assert_eq!(MxPostalCode::query().count().await?, SETTLEMENTS);

    // ISO-8859-1 a UTF-8, ceros a la izquierda, tipo vacío y ciudad vacía.
    assert_eq!(named("San Ángel").await?.municipality, "Álvaro Obregón");
    assert_eq!(named("Tlacopac").await?.postal_code, "01000");
    assert_eq!(named("Mitras Centro").await?.settlement_type, "Colonia");
    assert_eq!(named("Ojocaliente").await?.city, None);
    assert_eq!(named("Americana").await?.city.as_deref(), Some("Guadalajara"));

    Ok(())
}

#[laravel::test(app = with_mx)]
async fn importing_again_updates_instead_of_duplicating(app: Application) -> laravel::Result<()> {
    import(&app).await;

    let mut americana = named("Americana").await?;
    update!(americana {
        municipality: "Valor viejo"
    })
    .await?;

    import(&app).await;

    let again = named("Americana").await?;
    assert_eq!((again.id, again.municipality.as_str()), (americana.id, "Guadalajara"));
    assert_eq!(MxPostalCode::query().count().await?, SETTLEMENTS);

    Ok(())
}

#[laravel::test(app = with_mx)]
async fn a_dry_run_writes_nothing(app: Application) -> laravel::Result<()> {
    app.command_args(["mx:sepomex:import", FIXTURE, "--dry-run"])
        .await
        .assert_successful()
        .assert_error_output_contains("19 asentamiento(s)");

    assert_eq!(MxState::query().count().await?, 0);
    assert_eq!(MxPostalCode::query().count().await?, 0);

    Ok(())
}

#[laravel::test(app = with_mx)]
async fn a_copy_in_utf8_with_commas_is_also_accepted(app: Application) -> laravel::Result<()> {
    // Con la marca de Excel al principio y líneas vacías al final...
    let contents = format!("\u{feff}{}\r\n\r\n", fixture_in_utf8()?.replace('|', ","));
    let http = client::fake().with("example.test/*", contents);

    app.command("mx:sepomex:import --url=https://example.test/copia.csv")
        .await
        .assert_successful()
        .assert_error_output_contains("0 línea(s) saltada(s)");

    http.assert_sent_count(1);
    assert_eq!(MxPostalCode::query().count().await?, SETTLEMENTS);
    assert_eq!(named("San Ángel").await?.postal_code, "01000");

    Ok(())
}

#[laravel::test(app = with_mx)]
async fn a_file_cut_short_is_refused(app: Application) -> laravel::Result<()> {
    let latin1 = std::fs::read(FIXTURE)?;
    let utf8 = fixture_in_utf8()?;
    let cut = "La última línea está cortada";

    // Mérida, Yucatán, es el estado 31: cortado tras el 3 pasaría por Baja California Sur (03)...
    let merida = b"97070|Garc\xeda Giner\xe9s|Colonia|M\xe9rida|Yucat\xe1n|M\xe9rida|97001|3";
    let at = latin1
        .windows(merida.len())
        .position(|bytes| bytes == merida)
        .expect("la línea está en el fixture")
        + merida.len();
    refused(&app, &latin1[..at], cut).await?;

    // A mitad de un carácter de dos bytes: leído como ISO-8859-1 estropearía todos los acentos...
    let at = utf8.rfind('Á').expect("Ánimas") + 1;
    refused(&app, &utf8.as_bytes()[..at], cut).await?;

    Ok(())
}

#[laravel::test(app = with_mx)]
async fn other_encodings_are_refused(app: Application) -> laravel::Result<()> {
    let utf8 = fixture_in_utf8()?;
    let encoding = "El archivo no está en ISO-8859-1 ni en UTF-8";

    // UTF-8 leído como ISO-8859-1 y vuelto a guardar.
    let twice: String = utf8.bytes().map(char::from).collect();
    refused(&app, twice, encoding).await?;
    // Una línea en ISO-8859-1 pegada a un archivo en UTF-8.
    let mixed = [utf8.as_bytes(), &std::fs::read(FIXTURE)?].concat();
    refused(&app, mixed, encoding).await?;
    // Acentos perdidos.
    refused(&app, utf8.replace('á', "\u{fffd}"), encoding).await?;
    // UTF-16, el «texto Unicode» de Excel.
    let utf16: Vec<u8> = "\u{feff}"
        .encode_utf16()
        .chain(utf8.encode_utf16())
        .flat_map(u16::to_le_bytes)
        .collect();
    refused(&app, utf16, encoding).await?;
    // CP850, el de la consola de Windows: «é» es 0x82.
    let cp850: Vec<u8> = utf8
        .replace('é', "\u{82}")
        .chars()
        .map(|char| u8::try_from(char).unwrap_or(b'?'))
        .collect();
    refused(&app, cp850, encoding).await?;

    Ok(())
}

#[laravel::test(app = with_mx)]
async fn a_file_without_settlements_is_refused(app: Application) -> laravel::Result<()> {
    let header = "d_codigo|d_asenta|d_tipo_asenta|D_mnpio|c_estado\n";

    refused(&app, header, "ningún asentamiento válido").await?;
    refused(
        &app,
        format!("{header}99|X|Colonia|Y|77\n"),
        "ningún asentamiento válido",
    )
    .await?;

    Ok(())
}

#[laravel::test(app = with_mx)]
async fn short_lines_in_the_middle_are_skipped(app: Application) -> laravel::Result<()> {
    let file = tempfile::NamedTempFile::new()?;
    std::fs::write(
        file.path(),
        "d_codigo|d_asenta|d_tipo_asenta|D_mnpio|c_estado|d_zona\n\
         50000|Centro|Colonia|Toluca|1\n\
         44100|Centro|Colonia|Guadalajara|14|Urbano\n",
    )?;

    app.command_args(["mx:sepomex:import", &file.path().to_string_lossy()])
        .await
        .assert_successful()
        .assert_error_output_contains("1 asentamiento(s), 0 repetido(s), 1 línea(s) saltada(s)");
    assert_eq!(named("Centro").await?.state_code, "14");

    Ok(())
}

#[laravel::test(app = with_mx)]
async fn a_bad_source_fails_without_touching_the_database(app: Application) -> laravel::Result<()> {
    let _http = client::fake()
        .with("example.test/caido.txt", 500)
        .with("example.test/otro.csv", "columna_a,columna_b\n1,2\n")
        .with("example.test/incompleto.csv", "d_codigo,d_asenta\n01000,Centro\n");
    let both = format!("mx:sepomex:import {FIXTURE} --url=https://example.test/caido.txt");

    for (command, message) in [
        ("mx:sepomex:import", "Falta la ruta"),
        ("mx:sepomex:import /no/existe.txt", "No se puede leer /no/existe.txt"),
        (both.as_str(), "no las dos"),
        (
            "mx:sepomex:import --url=https://example.test/caido.txt",
            "La descarga devolvió 500",
        ),
        (
            "mx:sepomex:import --url=https://example.test/otro.csv",
            "falta d_codigo",
        ),
        (
            "mx:sepomex:import --url=https://example.test/incompleto.csv",
            "d_tipo_asenta, d_mnpio, c_estado",
        ),
    ] {
        app.command(command)
            .await
            .assert_failed()
            .assert_error_output_contains(message);
    }

    assert_eq!(MxState::query().count().await?, 0);
    assert_eq!(MxPostalCode::query().count().await?, 0);

    Ok(())
}

#[laravel::test]
async fn messages_are_translated() {
    configure()
        .with_env("APP_LOCALE", "en")
        .create()
        .command("mx:sepomex:import")
        .await
        .assert_failed()
        .assert_error_output_contains("The path to the SEPOMEX CSV (or --url) is missing.");
}
