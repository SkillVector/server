use std::{
    error::Error,
    ffi::OsStr,
    fs,
    io::{self, Write},
    path::Path,
};

use skillvector_server::config::{DatabaseConfig, DatabaseKind};

fn prompt(label: &str) -> io::Result<String> {
    print!("{label}");
    io::stdout().flush()?;
    let mut value = String::new();
    if io::stdin().read_line(&mut value)? == 0 {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    Ok(value.trim().to_owned())
}

fn optional(value: String) -> Option<String> {
    (!value.is_empty()).then_some(value)
}

fn save(config: &DatabaseConfig) -> io::Result<()> {
    let path = Path::new(DatabaseConfig::PATH);
    fs::create_dir_all(path.parent().unwrap())?;
    let temp = path.with_extension(format!("json.{}", uuid::Uuid::new_v4()));
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&temp)?;
    let result = (|| {
        serde_json::to_writer(&mut file, config)?;
        file.sync_all()?;
        fs::rename(&temp, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(temp);
    }
    result
}

pub(super) fn run(action: &OsStr) -> Result<(), Box<dyn Error>> {
    if action == "status" {
        let development = std::env::var("APP_ENV").as_deref() == Ok("development");
        let config = DatabaseConfig::load(development)?;
        let source = if development {
            "开发模式，内存数据库"
        } else if DatabaseConfig::has_env() {
            "环境变量"
        } else if Path::new(DatabaseConfig::PATH).exists() {
            DatabaseConfig::PATH
        } else {
            "默认配置"
        };
        println!("数据库 {}（{source}）", config.kind.name());
        return Ok(());
    }
    if action == "reset" {
        match fs::remove_file(DatabaseConfig::PATH) {
            Ok(()) => (),
            Err(err) if err.kind() == io::ErrorKind::NotFound => (),
            Err(err) => return Err(err.into()),
        }
        println!("已清除本地数据库配置，未删除数据库。环境变量仍优先，重启后生效。");
        return Ok(());
    }
    if action != "set" {
        return Err("usage: skillvector-server db set|status|reset".into());
    }
    let kind = prompt("数据库类型 (sqlite/postgres/mysql/mariadb/libsql/turso): ")?.parse()?;
    let mut config = DatabaseConfig {
        kind,
        url: rpassword::prompt_password("连接 URL（隐藏输入）: ")?,
        username: None,
        password: None,
        auth_token: None,
    };
    config.validate()?;
    match kind {
        DatabaseKind::Postgres | DatabaseKind::Mysql | DatabaseKind::Mariadb => {
            config.username = optional(prompt("用户名（可留空）: ")?);
            config.password = optional(rpassword::prompt_password("密码（可留空）: ")?);
        }
        DatabaseKind::Libsql | DatabaseKind::Turso => {
            config.auth_token = optional(rpassword::prompt_password("认证令牌（可留空）: ")?);
        }
        DatabaseKind::Sqlite => (),
    }
    config.validate()?;
    save(&config)?;
    println!(
        "已保存 {} 配置，重启后生效。切换数据库不会复制数据。",
        kind.name()
    );
    if DatabaseConfig::has_env() || std::env::var("APP_ENV").as_deref() == Ok("development") {
        println!("当前环境变量或开发模式会覆盖本地数据库配置。");
    }
    Ok(())
}
