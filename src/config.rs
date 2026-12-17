// -*- Rust -*-
//
// Configuration, from the command line, the environment and a file.
//
// A setting on the command line has priority over the same setting in the environment, which has priority over the file,
// which has priority over the default.  Options has each of them once, for all three places: "clap" reads the first two, and
// "serde" reads the file.  Config has the result.
//
// Copyright 1992-2026 Deven T. Corzine <deven@ties.org>
//
// SPDX-License-Identifier: MIT
//

use crate::phoenix::{LIBDIR, PORT};
use clap::builder::BoolishValueParser;
use clap::{Args, Parser, ValueEnum};
use serde::Deserialize;
use std::error::Error;
use std::ffi::OsString;
use std::fmt;
use std::fs;
use std::io::{self, ErrorKind};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::path::{Path, PathBuf, absolute};
use std::str::FromStr;
use std::time::Duration;
use tracing_subscriber::filter::{LevelFilter, ParseError, Targets};

// Name of the configuration file in the library directory, which is read if there is one.
const CONFIG_FILE: &str = "config.toml";

// Configuration of the server.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Config {
    pub config_file: Option<PathBuf>, // configuration file, if it isn't the usual one
    pub lib_dir: PathBuf,             // directory the server runs in
    pub daemonize: bool,              // run in the background?
    pub user: Option<String>,         // user to run as, if started by root
    pub log: String,                  // what to log
    pub bind_addr: IpAddr,            // address to listen on
    pub telnet_port: u16,             // TCP port to listen on for TELNET
    pub terminal: TerminalConfig,     // sizes of terminals
    pub time_format: TimeFormat,      // how times are displayed, unless the user says otherwise
    pub enable_guests: bool,          // is there a guest account?
    pub login_attempts: u32,          // login attempts allowed on a connection
    pub login_timeout: Duration,      // time allowed for signing on
}

// How times are displayed.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum TimeFormat {
    #[default]
    Verbose,
    Terse,
    Both,
}

impl TimeFormat {
    // Get the value for the "time_format" system variable.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Verbose => "verbose",
            Self::Terse => "terse",
            Self::Both => "both",
        }
    }
}

// Sizes of terminals.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TerminalConfig {
    pub width: u16,     // width, unless the client says otherwise
    pub height: u16,    // height, unless the client says otherwise
    pub min_width: u16, // smallest width used, whatever the client says
}

impl Default for TerminalConfig {
    fn default() -> Self {
        TerminalConfig { width: 80, height: 24, min_width: 10 }
    }
}

impl Default for Config {
    fn default() -> Self {
        Config {
            config_file: None,
            lib_dir: PathBuf::from(LIBDIR),
            daemonize: false,
            user: None,
            log: String::from("info"),
            bind_addr: IpAddr::V4(Ipv4Addr::UNSPECIFIED),
            telnet_port: PORT,
            terminal: TerminalConfig::default(),
            time_format: TimeFormat::default(),
            enable_guests: true,
            login_attempts: 3,
            login_timeout: Duration::from_secs(60),
        }
    }
}

// Conferencing system server.
#[derive(Debug, Default, Deserialize, Parser)]
#[command(name = "Phoenix", version = concat!(env!("CARGO_PKG_VERSION"), " (Rust version)"), about, args_override_self = true)]
#[serde(default, deny_unknown_fields)]
pub struct Options {
    /// Do nothing if a server is running already, and run in the background otherwise (to start it from cron)
    #[arg(long)]
    #[serde(skip)]
    pub cron: bool,

    /// Configuration file [default: config.toml in the library directory, if there is one]
    #[arg(long, value_name = "FILE", env = "PHOENIX_CONFIG_FILE")]
    #[serde(skip)]
    pub config_file: Option<PathBuf>,

    // Library directory.
    #[arg(long, value_name = "DIR", env = "PHOENIX_LIB_DIR", help = format!("Library directory, with the password file and the logs [default: {LIBDIR}]"))]
    pub lib_dir: Option<PathBuf>,

    /// Run in the background
    #[arg(long, value_name = "BOOL", env = "PHOENIX_DAEMONIZE", num_args = 0..=1, require_equals = true, default_missing_value = "true", value_parser = BoolishValueParser::new())]
    pub daemonize: Option<bool>,

    /// User to run as once the port is open, if started by root
    #[arg(long, value_name = "USER", env = "PHOENIX_USER")]
    pub user: Option<String>,

    /// What to log: "error", "warn", "info", "debug" or "trace", also for single modules, e.g.
    /// "info,phoenix_cmc::session=debug" [default: info]
    #[arg(long, value_name = "LEVEL", env = "PHOENIX_LOG")]
    pub log: Option<String>,

    /// Accept connections over IPv6 as well as IPv4
    #[arg(long, value_name = "BOOL", env = "PHOENIX_IPV6", num_args = 0..=1, require_equals = true, default_missing_value = "true", value_parser = BoolishValueParser::new())]
    pub ipv6: Option<bool>,

    /// Address to listen on, for connections to this address only [default: all addresses]
    #[arg(long, value_name = "ADDRESS", env = "PHOENIX_BIND_ADDR")]
    pub bind_addr: Option<IpAddr>,

    #[command(flatten)]
    pub telnet: TelnetOptions,

    #[command(flatten)]
    pub terminal: TerminalOptions,

    #[command(flatten)]
    pub session: SessionOptions,

    #[command(flatten)]
    pub users: UserOptions,
}

#[derive(Args, Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct TelnetOptions {
    // TCP port to listen on for TELNET.
    #[arg(long = "telnet-port", value_name = "PORT", env = "PHOENIX_TELNET_PORT", help = format!("TCP port to listen on for TELNET [default: {PORT}]"))]
    pub port: Option<u16>,
}

#[derive(Args, Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct TerminalOptions {
    /// Terminal width, unless the client says otherwise [default: 80]
    #[arg(long = "terminal-width", value_name = "COLUMNS", env = "PHOENIX_TERMINAL_WIDTH")]
    pub width: Option<u16>,

    /// Terminal height, unless the client says otherwise [default: 24]
    #[arg(long = "terminal-height", value_name = "LINES", env = "PHOENIX_TERMINAL_HEIGHT")]
    pub height: Option<u16>,

    /// Smallest terminal width used, whatever the client says [default: 10]
    #[arg(long = "terminal-min-width", value_name = "COLUMNS", env = "PHOENIX_TERMINAL_MIN_WIDTH")]
    pub min_width: Option<u16>,
}

// Defaults for the system variables of a session, which its user can set.
#[derive(Args, Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SessionOptions {
    /// How times are displayed, unless the user says otherwise [default: verbose]
    #[arg(long, value_name = "FORMAT", env = "PHOENIX_TIME_FORMAT")]
    pub time_format: Option<TimeFormat>,
}

#[derive(Args, Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct UserOptions {
    /// Have a guest account, which needs no password [default: true]
    #[arg(long, value_name = "BOOL", env = "PHOENIX_ENABLE_GUESTS", overrides_with = "disable_guests", num_args = 0..=1, require_equals = true, default_missing_value = "true", value_parser = BoolishValueParser::new())]
    pub enable_guests: Option<bool>,

    /// Have no guest account
    #[arg(long, overrides_with = "enable_guests")]
    #[serde(skip)]
    pub disable_guests: bool,

    /// Login attempts allowed on a connection [default: 3]
    #[arg(long, value_name = "NUMBER", env = "PHOENIX_LOGIN_ATTEMPTS")]
    pub login_attempts: Option<u32>,

    /// Time allowed for signing on, in seconds [default: 60]
    #[arg(long, value_name = "SECONDS", env = "PHOENIX_LOGIN_TIMEOUT")]
    pub login_timeout: Option<u64>,
}

// Error in the configuration.
#[derive(Debug)]
pub enum ConfigError {
    Read(PathBuf, io::Error),        // the file can't be read
    Parse(PathBuf, toml::de::Error), // the file isn't valid
    Value(&'static str, String),     // a setting has a value which can't be used, for this reason
    Readonly(String),                // a setting can't be changed while the server runs
}

impl Error for ConfigError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Read(_, err) => Some(err),
            Self::Parse(_, err) => Some(err),
            Self::Value(..) | Self::Readonly(_) => None,
        }
    }
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Read(path, err) => write!(f, "{}: {}", path.display(), err),
            Self::Parse(path, err) => write!(f, "{}: {}", path.display(), err.to_string().trim_end()),
            Self::Value(name, reason) => write!(f, "{name}: {reason}"),
            Self::Readonly(name) => write!(f, "{name} can't be changed while the server runs"),
        }
    }
}

impl Config {
    // Get the configuration from the options given on the command line and in the environment, and from the file.
    pub fn load(options: Options) -> Result<Self, ConfigError> {
        let defaults = Self::default();

        // A configuration file which is asked for has to exist.  The usual one doesn't.
        let config_file = options.config_file.as_deref().map(absolute_path).transpose()?;
        let file = match &config_file {
            Some(path) => Options::read(path)?,
            None => {
                let path = options.lib_dir.as_ref().unwrap_or(&defaults.lib_dir).join(CONFIG_FILE);
                match Options::read(&path) {
                    Err(ConfigError::Read(_, e)) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => Options::default(),
                    result => result?,
                }
            }
        };

        // (The server changes its current directory, and starts itself again, so paths have to be absolute.)
        let config = Config {
            config_file,
            lib_dir: absolute_path(&options.lib_dir.or(file.lib_dir).unwrap_or(defaults.lib_dir))?,
            // (Cron would wait for a server in the foreground, so only another option keeps it there.)
            daemonize: options.daemonize.or(options.cron.then_some(true)).or(file.daemonize).unwrap_or(defaults.daemonize),
            user: options.user.or(file.user),
            log: options.log.or(file.log).unwrap_or(defaults.log),
            bind_addr: match (options.bind_addr.or(file.bind_addr), options.ipv6.or(file.ipv6)) {
                (Some(IpAddr::V4(addr)), Some(true)) => {
                    return Err(ConfigError::Value("bind addr", format!("{addr} is an IPv4 address, but IPv6 is turned on")));
                }
                (Some(addr), _) => addr,
                (None, Some(true)) => IpAddr::V6(Ipv6Addr::UNSPECIFIED), // (This is for IPv4 too.)
                (None, _) => defaults.bind_addr,
            },
            telnet_port: options.telnet.port.or(file.telnet.port).unwrap_or(defaults.telnet_port),
            terminal: TerminalConfig {
                width: options.terminal.width.or(file.terminal.width).unwrap_or(defaults.terminal.width),
                height: options.terminal.height.or(file.terminal.height).unwrap_or(defaults.terminal.height),
                min_width: options.terminal.min_width.or(file.terminal.min_width).unwrap_or(defaults.terminal.min_width),
            },
            time_format: options.session.time_format.or(file.session.time_format).unwrap_or(defaults.time_format),
            enable_guests: !options.users.disable_guests && options.users.enable_guests.or(file.users.enable_guests).unwrap_or(defaults.enable_guests),
            login_attempts: options.users.login_attempts.or(file.users.login_attempts).unwrap_or(defaults.login_attempts),
            login_timeout: options.users.login_timeout.or(file.users.login_timeout).map_or(defaults.login_timeout, Duration::from_secs),
        };
        config.check()?;
        Ok(config)
    }

    // Get the names and values of all settings, as in the configuration file, and whether they can be changed while the server
    // runs.
    pub fn settings(&self) -> Vec<(&'static str, String, bool)> {
        let path = |path: &Path| path.display().to_string();
        vec![
            ("config_file", self.config_file.as_deref().map_or_else(|| String::from("(none)"), path), false),
            ("lib_dir", path(&self.lib_dir), false),
            ("user", self.user.clone().unwrap_or_else(|| String::from("(not set)")), false),
            ("bind_addr", self.bind_addr.to_string(), false),
            ("telnet_port", self.telnet_port.to_string(), false),
            ("log", self.log.clone(), true),
            ("terminal_width", self.terminal.width.to_string(), true),
            ("terminal_height", self.terminal.height.to_string(), true),
            ("terminal_min_width", self.terminal.min_width.to_string(), true),
            ("time_format", self.time_format.as_str().to_string(), true),
            ("enable_guests", self.enable_guests.to_string(), true),
            ("login_attempts", self.login_attempts.to_string(), true),
            ("login_timeout", self.login_timeout.as_secs().to_string(), true),
        ]
    }

    // Change a setting while the server runs.
    pub fn set(&mut self, name: &str, value: &str) -> Result<(), ConfigError> {
        fn parse<T: FromStr>(name: &'static str, value: &str, expected: &str) -> Result<T, ConfigError> {
            value.parse().map_err(|_| ConfigError::Value(name, format!("\"{value}\" isn't {expected}")))
        }
        const NUMBER: &str = "a number which can be used here";

        let mut config = self.clone();
        match name {
            "log" => config.log = value.to_string(),
            "terminal_width" => config.terminal.width = parse("terminal width", value, NUMBER)?,
            "terminal_height" => config.terminal.height = parse("terminal height", value, NUMBER)?,
            "terminal_min_width" => config.terminal.min_width = parse("terminal min width", value, NUMBER)?,
            "time_format" => {
                let format = <TimeFormat as ValueEnum>::from_str(value, true);
                config.time_format = format.map_err(|_| ConfigError::Value("time format", format!("\"{value}\" isn't \"verbose\", \"terse\" or \"both\"")))?;
            }
            "enable_guests" => {
                config.enable_guests = match value.to_ascii_lowercase().as_str() {
                    "true" | "on" | "yes" => true,
                    "false" | "off" | "no" => false,
                    _ => return Err(ConfigError::Value("enable guests", format!("\"{value}\" isn't \"on\" or \"off\""))),
                }
            }
            "login_attempts" => config.login_attempts = parse("login attempts", value, NUMBER)?,
            "login_timeout" => config.login_timeout = Duration::from_secs(parse("login timeout", value, NUMBER)?),
            _ => return Err(ConfigError::Readonly(name.to_string())),
        }
        config.check()?;
        *self = config;
        Ok(())
    }

    // Check the values which their types allow, but which can't be used.
    fn check(&self) -> Result<(), ConfigError> {
        if self.telnet_port == 0 {
            return Err(ConfigError::Value("telnet port", String::from("must be from 1 to 65535")));
        }
        let TerminalConfig { width, height, min_width } = self.terminal;
        if min_width == 0 || width < min_width {
            return Err(ConfigError::Value("terminal width", format!("{width} is less than the smallest width, {}", min_width.max(1))));
        }
        if height == 0 {
            return Err(ConfigError::Value("terminal height", String::from("must be at least 1")));
        }
        if self.login_attempts == 0 {
            return Err(ConfigError::Value("login attempts", String::from("must be at least 1")));
        }
        if self.login_timeout.is_zero() {
            return Err(ConfigError::Value("login timeout", String::from("must be at least 1 second")));
        }
        self.log_filter()?;
        Ok(())
    }

    // Get the address and port to listen on for TELNET.
    pub fn telnet_addr(&self) -> SocketAddr {
        SocketAddr::new(self.bind_addr, self.telnet_port)
    }

    // Get the filter for what to log.
    pub fn log_filter(&self) -> Result<Targets, ConfigError> {
        // (A single word which isn't a level would be taken for the name of a module, so a misspelled level would turn off
        // everything.  Nothing at all would stand for "error".)
        for part in self.log.split(',').filter(|part| !part.contains('=')) {
            if part.is_empty() || part.parse::<LevelFilter>().is_err() {
                return Err(ConfigError::Value("log", format!("\"{part}\" isn't a level")));
            }
        }
        self.log.parse().map_err(|e: ParseError| ConfigError::Value("log", e.to_string()))
    }

    // Get the arguments to start the server again with the same options as this one, given its own arguments.  The file and
    // the environment are looked at again.
    pub fn restart_args(&self, args: impl IntoIterator<Item = OsString>) -> Vec<OsString> {
        // (The server to be started replaces this one, so "--cron" would be wrong.  Later options replace earlier ones.)
        let mut args: Vec<OsString> = args.into_iter().filter(|arg| arg != "--cron").collect();
        let mut paths: Vec<OsString> = vec!["--lib-dir".into(), self.lib_dir.clone().into()];
        if let Some(config_file) = &self.config_file {
            paths.extend(["--config-file".into(), config_file.clone().into()]);
        }
        if !args.ends_with(&paths) {
            args.extend(paths); // (They are there already if the server was restarted before.)
        }
        args
    }
}

impl Options {
    // Read a configuration file.  (Paths in it are relative to the directory it is in.)
    fn read(path: &Path) -> Result<Self, ConfigError> {
        let text = fs::read_to_string(path).map_err(|e| ConfigError::Read(path.to_path_buf(), e))?;
        let mut options: Options = toml::from_str(&text).map_err(|e| ConfigError::Parse(path.to_path_buf(), e))?;
        if let (Some(lib_dir), Some(dir)) = (&mut options.lib_dir, path.parent()) {
            *lib_dir = dir.join(&lib_dir);
        }
        Ok(options)
    }
}

// Make a path absolute.
fn absolute_path(path: &Path) -> Result<PathBuf, ConfigError> {
    absolute(path).map_err(|e| ConfigError::Read(path.to_path_buf(), e))
}

const fn assert_send_sync_static<T: Send + Sync + 'static>() {}
const _: () = {
    assert_send_sync_static::<Config>();
    assert_send_sync_static::<ConfigError>();
    assert_send_sync_static::<Options>();
    assert_send_sync_static::<SessionOptions>();
    assert_send_sync_static::<TelnetOptions>();
    assert_send_sync_static::<TerminalConfig>();
    assert_send_sync_static::<TerminalOptions>();
    assert_send_sync_static::<TimeFormat>();
    assert_send_sync_static::<UserOptions>();
};

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

    // Make a directory with a configuration file in it.
    fn directory(name: &str, config: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("phoenix-config-test-{}-{name}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(CONFIG_FILE), config).unwrap();
        dir
    }

    // Load the configuration for a command line.
    fn load(args: &[&str]) -> Result<Config, ConfigError> {
        Config::load(Options::try_parse_from([&["phoenixd"], args].concat()).unwrap())
    }

    #[test]
    fn test_options() {
        Options::command().debug_assert();
        for args in [&["--telnet-port"][..], &["--telnet-port", "x"], &["--telnet-port", "65536"], &["--daemonize=maybe"], &["--nosuch"], &["extra"]] {
            assert!(Options::try_parse_from([&["phoenixd"], args].concat()).is_err(), "{args:?}");
        }
    }

    #[test]
    fn test_example_file() {
        // The example file has all settings, with their defaults.
        let example = include_str!("../config.example.toml");
        let dir = directory("example", example);
        let config = load(&["--lib-dir", dir.to_str().unwrap()]).unwrap();
        assert_eq!(config, Config { lib_dir: dir.clone(), ..Config::default() });
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn test_priority() {
        let dir = directory("priority", "daemonize = true\nlog = \"warn\"\n[telnet]\nport = 1234\n");
        let lib_dir = dir.to_str().unwrap();

        // The file has priority over the defaults, and the command line over the file.
        let config = load(&["--lib-dir", lib_dir]).unwrap();
        assert_eq!((config.daemonize, config.log.as_str(), config.telnet_port), (true, "warn", 1234));
        let config = load(&["--lib-dir", lib_dir, "--telnet-port", "2345", "--daemonize=false", "--log", "debug"]).unwrap();
        assert_eq!((config.daemonize, config.log.as_str(), config.telnet_port), (false, "debug", 2345));

        // A file which is asked for replaces the usual one.  The library directory in it is relative to the file.
        let other = dir.join("other.toml");
        fs::write(&other, "lib_dir = \"lib\"\n").unwrap();
        let config = load(&["--config-file", other.to_str().unwrap()]).unwrap();
        assert_eq!(config, Config { config_file: Some(other), lib_dir: dir.join("lib"), ..Config::default() });
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn test_guests() {
        // The last one of the two flags counts, and both have priority over the file.
        for (file, args, expected) in [
            ("", &[][..], true),
            ("", &["--disable-guests"], false),
            ("", &["--disable-guests", "--enable-guests"], true),
            ("", &["--enable-guests", "--disable-guests"], false),
            ("[users]\nenable_guests = false\n", &[], false),
            ("[users]\nenable_guests = false\n", &["--enable-guests"], true),
            ("[users]\nenable_guests = true\n", &["--disable-guests"], false),
        ] {
            let dir = directory("guests", file);
            let config = load(&[&["--lib-dir", dir.to_str().unwrap()], args].concat()).unwrap();
            assert_eq!(config.enable_guests, expected, "{file:?} {args:?}");
            fs::remove_dir_all(&dir).unwrap();
        }
    }

    #[test]
    fn test_addresses() {
        let dir = directory("addresses", "");
        let lib_dir = dir.to_str().unwrap();
        for (args, expected) in [
            (&[][..], Some("0.0.0.0:9999")),
            (&["--ipv6"], Some("[::]:9999")),
            (&["--ipv6=false"], Some("0.0.0.0:9999")),
            (&["--bind-addr", "127.0.0.1"], Some("127.0.0.1:9999")),
            (&["--bind-addr", "::1"], Some("[::1]:9999")),
            (&["--bind-addr", "::1", "--ipv6"], Some("[::1]:9999")),
            (&["--bind-addr", "127.0.0.1", "--ipv6"], None),
        ] {
            let config = load(&[&["--lib-dir", lib_dir, "--telnet-port", "9999"], args].concat());
            assert_eq!(config.ok().map(|config| config.telnet_addr().to_string()).as_deref(), expected, "{args:?}");
        }
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn test_errors() {
        let dir = directory("errors", "");
        let file = dir.join(CONFIG_FILE);
        let lib_dir = dir.to_str().unwrap();
        for (text, expected) in [
            ("daemon = true\n", "unknown field `daemon`"),
            ("cron = true\n", "unknown field `cron`"),
            ("[telnet]\nprot = 23\n", "unknown field `prot`"),
            ("[telnet]\nport = 70000\n", "invalid value: integer `70000`"),
            ("daemonize = \"maybe\"\n", "invalid type: string \"maybe\""),
            ("daemonize\n", "TOML parse error at line 1"),
            ("[session]\ntime_format = \"short\"\n", "unknown variant `short`, expected one of `verbose`, `terse`, `both`"),
        ] {
            fs::write(&file, text).unwrap();
            let error = load(&["--lib-dir", lib_dir]).unwrap_err().to_string();
            assert!(error.starts_with(file.to_str().unwrap()) && error.contains(expected), "{text:?}: {error}");
        }
        fs::write(&file, "[telnet]\nport = 0\n").unwrap();
        assert_eq!(load(&["--lib-dir", lib_dir]).unwrap_err().to_string(), "telnet port: must be from 1 to 65535");
        for (text, expected) in [
            ("[terminal]\nwidth = 5\n", "terminal width: 5 is less than the smallest width, 10"),
            ("[terminal]\nmin_width = 0\nwidth = 0\n", "terminal width: 0 is less than the smallest width, 1"),
            ("[terminal]\nheight = 0\n", "terminal height: must be at least 1"),
            ("[users]\nlogin_attempts = 0\n", "login attempts: must be at least 1"),
            ("[users]\nlogin_timeout = 0\n", "login timeout: must be at least 1 second"),
        ] {
            fs::write(&file, text).unwrap();
            assert_eq!(load(&["--lib-dir", lib_dir]).unwrap_err().to_string(), expected);
        }
        fs::write(&file, "").unwrap();
        for (log, expected) in [
            ("loud", Some("log: \"loud\" isn't a level")),
            ("", Some("log: \"\" isn't a level")),
            ("info,phoenix_cmc::session", Some("log: \"phoenix_cmc::session\" isn't a level")),
            ("phoenix_cmc=loud", Some("log: error parsing level filter")),
            ("info,phoenix_cmc::session=debug", None),
            ("off", None),
        ] {
            let error = load(&["--lib-dir", lib_dir, "--log", log]).err().map(|e| e.to_string());
            assert!(
                error.as_deref().zip(expected).is_some_and(|(error, expected)| error.starts_with(expected)) || error.is_none() && expected.is_none(),
                "{log:?}: {error:?}"
            );
        }

        // The usual file doesn't have to exist, but one which is asked for does.
        fs::remove_dir_all(&dir).unwrap();
        assert!(load(&["--lib-dir", lib_dir]).is_ok());
        let error = load(&["--config-file", file.to_str().unwrap()]).unwrap_err().to_string();
        assert_eq!(error, format!("{}: No such file or directory (os error 2)", file.display()));
    }

    #[test]
    fn test_daemonize() {
        // The server runs in the foreground unless told otherwise, except from cron.
        let dir = directory("daemonize", "");
        let daemonize = |text: &str, args: &[&str]| {
            fs::write(dir.join(CONFIG_FILE), text).unwrap();
            load(&[&["--lib-dir", dir.to_str().unwrap()], args].concat()).unwrap().daemonize
        };
        assert!(!daemonize("", &[]));
        assert!(daemonize("", &["--daemonize"]));
        assert!(daemonize("daemonize = true", &[]));
        assert!(!daemonize("daemonize = true", &["--daemonize=false"]));
        assert!(daemonize("", &["--cron"]));
        assert!(daemonize("daemonize = false", &["--cron"]));
        assert!(!daemonize("", &["--cron", "--daemonize=false"]));
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn test_restart_args() {
        // Restarting gives the same configuration, from another directory, and without "--cron".
        let args = ["--cron", "--lib-dir", "some/dir", "--telnet-port", "1234", "--daemonize"];
        let config = load(&args).unwrap();
        let args = config.restart_args(args.map(OsString::from));
        let options = Options::try_parse_from([vec![OsString::from("phoenixd")], args.clone()].concat()).unwrap();
        assert!(!options.cron);
        assert_eq!(options.lib_dir.as_ref(), Some(&config.lib_dir));
        assert!(config.lib_dir.is_absolute());
        assert_eq!(Config::load(options).unwrap(), config);
        assert_eq!(config.restart_args(args.clone()), args); // (They don't get longer every time.)
    }
}
