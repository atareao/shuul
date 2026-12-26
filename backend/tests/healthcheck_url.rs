//! Guards for the `fix-healthcheck-url` change (RED phase).
//!
//! Spec: `openspec/changes/fix-healthcheck-url/design.md` → decisions 1 y 2.
//!
//! El backend monta la ruta de salud exactamente en `/api/v1/health` (sin barra
//! final); la variante con barra no casa con el router y cae en el fallback de la
//! SPA, que responde `200 text/html`. Como el healthcheck usa `curl -f`, ese `200`
//! lo da por bueno y el contenedor se declara `healthy` sin haber tocado nunca el
//! endpoint real: un falso positivo permanente.
//!
//! Las dos propiedades se comprueban sobre *texto del repositorio*, así que no
//! necesitan servidor ni base de datos:
//!
//! 1. El bloque `healthcheck:` de `compose.yml` apunta a la URL canónica
//!    `http://localhost:3000/api/v1/health`.
//! 2. Ni `compose.yml`, ni `SELF-HOSTING.md`, ni `docs/docker.md` repiten la
//!    variante con barra final `/api/v1/health/`.
//!
//! Cada ruta se deriva de `CARGO_MANIFEST_DIR`, de modo que las guardas no dependen
//! del directorio desde el que se lanza `cargo test`.
use std::fs;
use std::path::{Path, PathBuf};

/// URL canónica de salud: la que registra el router del backend.
const HEALTH_URL: &str = "http://localhost:3000/api/v1/health";

/// La misma URL con la barra final que provoca el falso positivo.
const HEALTH_URL_TRAILING_SLASH: &str = "http://localhost:3000/api/v1/health/";

/// Subcadena prohibida en `compose.yml` y en la documentación.
const FORBIDDEN_SUBSTRING: &str = "/api/v1/health/";

/// Ficheros del repositorio que documentan o configuran el healthcheck.
const GUARDED_FILES: [&str; 3] = ["compose.yml", "SELF-HOSTING.md", "docs/docker.md"];

/// Extrae las URLs de salud encontradas en `text`, con su número de línea.
///
/// Se devuelve la línea entera (recortada) para que el fallo del assert señale
/// dónde está la URL mal escrita sin volcar el fichero completo.
fn healthcheck_urls(text: &str) -> Vec<(usize, String)> {
    text.lines()
        .enumerate()
        .filter(|(_, line)| line.contains(FORBIDDEN_SUBSTRING))
        .map(|(index, line)| (index + 1, line.trim().to_string()))
        .collect()
}

/// Devuelve el contenido de un fichero del repositorio o falla con un mensaje útil.
fn repo_file(relative: &str) -> PathBuf {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join(relative);
    assert!(
        path.is_file(),
        "no se encuentra el fichero {}",
        path.display()
    );
    path
}

/// Lee un fichero del repositorio como texto.
fn read_repo_file(relative: &str) -> String {
    let path = repo_file(relative);
    fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("no se puede leer {}: {error}", path.display()))
}

/// Devuelve las líneas del bloque `healthcheck:` de un compose, con su número.
///
/// El bloque termina en la primera línea no vacía cuya indentación sea menor o
/// igual que la de la propia clave `healthcheck:`, o al final del fichero. Las
/// líneas en blanco se descartan: separan bloques y no aportan URLs.
fn healthcheck_block(compose: &str) -> Vec<(usize, String)> {
    let mut block = Vec::new();
    let mut key_indent = None;
    for (index, line) in compose.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        let indent = line.len() - line.trim_start().len();
        match key_indent {
            // La clave `healthcheck:` aún no ha aparecido: se ignora.
            None => {
                if line.trim_start() == "healthcheck:" {
                    key_indent = Some(indent);
                }
            },
            // Dentro del bloque: una línea con indentación menor o igual cierra el bloque.
            Some(key) => {
                if indent <= key {
                    break;
                }
                block.push((index + 1, line.to_string()));
            },
        }
    }
    block
}

/// El healthcheck del contenedor debe llamar a la URL canónica, sin barra final.
#[test]
fn el_healthcheck_del_compose_apunta_a_la_url_canonica() {
    let compose = read_repo_file("compose.yml");
    let block = healthcheck_block(&compose);
    assert!(
        !block.is_empty(),
        "compose.yml no declara ningún bloque `healthcheck:`"
    );

    let urls: Vec<String> = block
        .iter()
        .filter(|(_, line)| line.contains(HEALTH_URL))
        .map(|(_, line)| line.trim().to_string())
        .collect();

    assert!(
        !urls.is_empty(),
        "el bloque `healthcheck:` de compose.yml no contiene la URL canónica \
         `{HEALTH_URL}`"
    );

    let offenders: Vec<String> = urls
        .into_iter()
        .filter(|url| url.ends_with(FORBIDDEN_SUBSTRING))
        .collect();
    assert!(
        offenders.is_empty(),
        "el healthcheck de compose.yml usa la URL con barra final `{HEALTH_URL_TRAILING_SLASH}`, \
         que cae en el fallback de la SPA (200 text/html) y da un falso positivo:\n{}",
        offenders.join("\n")
    );
}

/// Ningún fichero del alcance debe volver a contener la variante con barra final.
#[test]
fn ningun_fichero_del_alcance_repite_la_url_con_barra_final() {
    let mut violations = Vec::new();
    for relative in GUARDED_FILES {
        let text = read_repo_file(relative);
        for (line, content) in healthcheck_urls(&text) {
            violations.push(format!("{relative}:{line}: {content}"));
        }
    }

    assert!(
        violations.is_empty(),
        "la URL de salud con barra final `{FORBIDDEN_SUBSTRING}` no casa con el router y \
         devuelve el index.html de la SPA:\n{}",
        violations.join("\n")
    );
}

/// Control positivo: una URL con barra final se detecta, así la guarda anterior no
/// puede pasar por no encontrar nada.
#[test]
fn una_url_de_salud_con_barra_final_se_detecta() {
    let text = format!("  - CMD\n  - curl\n  - {HEALTH_URL_TRAILING_SLASH}\n");
    let found = healthcheck_urls(&text);
    assert_eq!(
        found.len(),
        1,
        "la variante con barra final debe detectarse, obtenido: {found:?}"
    );
    assert_eq!(found[0].0, 3, "debe señalarse la línea de la URL");
}

/// Control negativo: la URL canónica —y cualquier otra ruta— no se marca.
#[test]
fn una_url_de_salud_sin_barra_final_no_se_detecta() {
    let text = format!("  - CMD\n  - curl\n  - {HEALTH_URL}\n");
    assert!(
        healthcheck_urls(&text).is_empty(),
        "la URL canónica `{HEALTH_URL}` no debe marcarse como violación"
    );
}

/// El bloque se recorta en la clave siguiente: el `healthcheck:` de un servicio no
/// arrastra las claves hermanas (`labels:`, `volumes:`…) del mismo nivel.
#[test]
fn el_bloque_healthcheck_se_recorta_en_la_clave_siguiente() {
    let compose = "\
services:
  shuul:
    healthcheck:
      test:
        - CMD
        - curl
        - -f
        - http://localhost:3000/api/v1/health
      interval: 60s
    labels:
      traefik.enable: true
";
    let block = healthcheck_block(compose);
    assert_eq!(
        block.len(),
        6,
        "el bloque debe contener solo sus claves, obtenido: {block:?}"
    );
    assert!(
        block.iter().any(|(_, line)| line.contains(HEALTH_URL)),
        "la URL del healthcheck debe estar dentro del bloque"
    );
    assert!(
        !block.iter().any(|(_, line)| line.contains("traefik")),
        "las claves hermanas no deben entrar en el bloque del healthcheck"
    );
}
