use chrono::Local;
use directories::ProjectDirs;
use std::{fs, sync::LazyLock};

static USE_LOGGER: LazyLock<bool> = LazyLock::new(|| init_logger());

pub fn log(message: String) {
    let message = redact(&message);
    if *USE_LOGGER {
        log::error!("{message}");
    } else {
        eprintln!("{message}");
    }
}

fn init_logger() -> bool {
    let file = match fs::File::create(get_and_create_log_path()) {
        Ok(val) => val,
        Err(e) => {
            eprint!("Failed to create file for logger, {:?}", e);
            return false;
        }
    };
    match simplelog::WriteLogger::init(
        simplelog::LevelFilter::Error,
        simplelog::Config::default(),
        file,
    ) {
        Ok(_) => true,
        Err(e) => {
            eprint!("Failed to init logger, {:?}", e);
            return false;
        }
    }
}

fn get_and_create_log_path() -> String {
    let mut path = ProjectDirs::from("de", "tvcon", "tvcon")
        .unwrap()
        .cache_dir()
        .to_owned();
    path.push("logs");
    if !path.exists() {
        std::fs::create_dir_all(&path).unwrap();
    }
    path.push(get_log_name());
    return path.to_string_lossy().to_string();
}

fn get_log_name() -> String {
    let current_time = Local::now();
    let formatted_time = current_time.format("%Y-%m-%d-%H-%M-%S").to_string();
    format!("{formatted_time}.log")
}

// This deliberately removes the whole URL, including path/query tokens, not just userinfo.
pub fn redact(message: &str) -> String {
    static URLS: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(r#"(?i)(?:[a-z][a-z0-9+.-]*://|https?%3a%2f%2f)[^\s\x00-\x1f\"'<>]+"#)
            .unwrap()
    });
    static SECRETS: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(r#"(?i)(\b(?:username|user|password|passwd|token|access_token|api_key|authorization|cookie)\b[\"']?\s*[:=]\s*)[^\r\n,;}]+"#).unwrap()
    });
    let message = URLS.replace_all(message, "[URL REDACTED]");
    SECRETS.replace_all(&message, "${1}[REDACTED]").into_owned()
}

#[cfg(test)]
mod redaction_tests {
    use super::redact;

    #[test]
    fn removes_full_urls_including_path_tokens_and_encoded_urls() {
        // Synthetic markers only: no provider or working credentials.
        let message = "failed https://example.invalid/PRIVATE_PATH?token=PRIVATE_QUERY ftp://example.invalid/PRIVATE_OTHER https%3A%2F%2Fexample.invalid%2FPRIVATE_ENCODED";
        let safe = redact(message);
        assert!(!safe.contains("PRIVATE_"));
        assert_eq!(safe.matches("[URL REDACTED]").count(), 3);
    }

    #[test]
    fn removes_credential_fields_and_authorization_headers() {
        let safe = redact(
            "username=PRIVATE_USER, password=PRIVATE_PASSWORD\nAuthorization: Bearer PRIVATE_TOKEN\nCookie: PRIVATE_COOKIE",
        );
        assert!(!safe.contains("PRIVATE_"));
        assert_eq!(safe.matches("[REDACTED]").count(), 4);
    }

    #[test]
    fn safe_diagnostics_are_unchanged() {
        assert_eq!(
            redact("TVCON_PLAYER:NETWORK_FAILED"),
            "TVCON_PLAYER:NETWORK_FAILED"
        );
    }
}
