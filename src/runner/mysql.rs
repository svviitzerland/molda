//! `mysql_user`, `mysql_db`, `mysql_variables` and `mysql_replication`, for
//! MySQL and MariaDB.
//!
//! It speaks through the `mysql` client that is on the server already, so no
//! Python driver has to be there. Passwords go in through a file handle, and
//! never through the list of processes.

use super::act::{Act, Done, Given, Touched};
use super::jinja::{Bad, text, unsupported, wrong};
use super::shell::{packed, quoted};
use crate::model::Change;
use serde_json::{Value, json};
use std::collections::BTreeMap;

/// How to get in.
struct Login {
    /// What goes into the option file, after the one of the person.
    options: String,
    config: String,
    /// Try `root` without a password first.
    implicit: bool,
    /// Said at the start of everything.
    hello: String,
}

/// A piece of text in SQL.
fn lit(text: &str) -> String {
    format!("'{}'", text.replace('\\', "\\\\").replace('\'', "''"))
}

fn name(text: &str) -> String {
    format!("`{}`", text.replace('`', "``"))
}

fn who(user: &str, host: &str) -> String {
    format!("{}@{}", lit(user), lit(host))
}

/// The client writes a tab, a line end and a backslash with a backslash.
fn plain(field: &str) -> String {
    let mut out = String::new();
    let mut chars = field.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some('0') => out.push('\0'),
            Some(other) => out.push(other),
            None => out.push('\\'),
        }
    }
    out
}

type Rows = Vec<Vec<String>>;

impl Login {
    fn take(g: &mut Given, act: &Act<'_>) -> Result<Login, Bad> {
        let mut options = String::new();
        let mut put = |key: &str, value: &str| -> Result<(), Bad> {
            if value.contains(['\n', '\r']) {
                return wrong(format!("`{key}` for the database has a line end in it"));
            }
            let value = value.replace('\\', "\\\\").replace('"', "\\\"");
            options.push_str(&format!("{key}=\"{value}\"\n"));
            Ok(())
        };
        let host = g
            .text(&["login_host"])
            .unwrap_or_else(|| "localhost".into());
        let port = g.number(&["login_port"])?.unwrap_or(3306);
        let socket = g.text(&["login_unix_socket"]);
        if let Some(socket) = &socket {
            put("socket", socket)?;
        } else if host != "localhost" || port != 3306 {
            put("host", &host)?;
            put("port", &port.to_string())?;
            put("protocol", "tcp")?;
        }
        for (key, names) in [
            ("user", &["login_user"][..]),
            ("password", &["login_password"]),
            ("ssl-cert", &["client_cert", "ssl_cert"]),
            ("ssl-key", &["client_key", "ssl_key"]),
            ("ssl-ca", &["ca_cert", "ssl_ca"]),
        ] {
            if let Some(value) = g.text(names) {
                put(key, &value)?;
            }
        }
        let wait = g.number(&["connect_timeout"])?.unwrap_or(30);
        put("connect-timeout", &wait.to_string())?;
        g.only("check_hostname", &Value::Null)?;
        let log = g.flag(&["sql_log_bin"]).unwrap_or(true);
        // Every answer has to look the same, whatever the server is set to.
        let mut hello = "SET SESSION sql_mode = REPLACE(REPLACE(REPLACE(@@sql_mode, 'ANSI_QUOTES', ''), 'NO_BACKSLASH_ESCAPES', ''), 'ANSI', '');\n".to_string();
        if !log {
            hello.push_str("SET SQL_LOG_BIN = 0;\n");
        }
        Ok(Login {
            options,
            config: g
                .path(&["config_file"], act)?
                .map_or_else(|| "\"$HOME/.my.cnf\"".into(), |p| quoted(&p)),
            implicit: g.flag(&["check_implicit_admin"]).unwrap_or(false),
            hello,
        })
    }

    fn script(&self, sql: &str) -> String {
        let client = |file: &str| {
            format!(
                "\"$m\" --defaults-file=/dev/fd/3 --batch --skip-column-names 3<<'MOLDA_END'\n{file}\nMOLDA_END\n"
            )
        };
        let body = quoted(&packed(format!("{}{sql}", self.hello).as_bytes()));
        let send = format!("printf %s {body} | base64 -d");
        let implicit = if self.implicit {
            format!(
                "if echo 'SELECT 1;' | {} then\n{send} | {} return $?\nfi\n",
                client("[client]\nuser=root\npassword=").replacen("3<<", ">/dev/null 2>&1 3<<", 1),
                client("[client]\nuser=root\npassword=")
            )
        } else {
            String::new()
        };
        // The file of the person first, and then what the task says, because
        // the last word counts. The two are joined on their way in.
        format!(
            "m=$(command -v mysql || command -v mariadb) || {{ echo 'this server has no mysql client' >&2; return 90; }}\n{implicit}conf={}\nold=''\n[ -r \"$conf\" ] && old=$(cat \"$conf\")\nmine=$(printf %s {} | base64 -d)\n{send} | \"$m\" --defaults-file=/dev/fd/3 --batch --skip-column-names 3<<MOLDA_END\n$old\n[client]\n$mine\nMOLDA_END\n",
            self.config,
            quoted(&packed(self.options.as_bytes()))
        )
    }

    /// Ask a few things at once. One answer for each.
    fn ask(&self, act: &Act<'_>, asked: &[String]) -> Result<Vec<Rows>, Bad> {
        let mut sql = String::new();
        for one in asked {
            sql.push_str(&format!("SELECT 'molda-next-answer';\n{one};\n"));
        }
        let heard = act.ask(&self.script(&sql))?;
        if !heard.ok() {
            // It may well be that the plan installs the database first.
            if act.plan && !act.touched.is_empty() {
                return Err(Bad::Unknown(
                    "the database can only be asked once the steps before this one have run".into(),
                ));
            }
            return wrong(format!(
                "the database did not answer. {}",
                heard.complaint()
            ));
        }
        let mut out: Vec<Rows> = Vec::new();
        for line in heard.out.lines() {
            if line == "molda-next-answer" {
                out.push(Vec::new());
            } else if let Some(rows) = out.last_mut() {
                rows.push(line.split('\t').map(plain).collect());
            }
        }
        if out.len() != asked.len() {
            return wrong("the database gave an answer that makes no sense");
        }
        Ok(out)
    }

    fn work(&self, act: &Act<'_>, sql: &[String], what: &str) -> Result<(), Bad> {
        if act.plan || sql.is_empty() {
            return Ok(());
        }
        act.work(&self.script(&(sql.join(";\n") + ";\n")))?
            .must(what)?;
        Ok(())
    }
}

pub fn db(act: &Act<'_>, mut g: Given) -> Result<Done, Bad> {
    let login = Login::take(&mut g, act)?;
    let names = g.list(&["name", "db"]).unwrap_or_default();
    let state = g.text(&["state"]).unwrap_or_else(|| "present".into());
    let encoding = g.text(&["encoding"]).unwrap_or_default();
    let collation = g.text(&["collation"]).unwrap_or_default();
    if !matches!(state.as_str(), "present" | "absent") {
        return unsupported(format!(
            "`mysql_db` with the state `{state}` is not done (yet)"
        ));
    }
    // These are about dumps, and do nothing here.
    g.skip(&[
        "target",
        "single_transaction",
        "quick",
        "ignore_tables",
        "force",
    ]);
    g.done()?;
    if names.is_empty() {
        return wrong("`mysql_db` was given no `name`");
    }
    if names.iter().any(|n| n == "all") {
        return wrong("`all` is not a database");
    }
    let there = &login.ask(
        act,
        &["SELECT SCHEMA_NAME FROM information_schema.SCHEMATA".into()],
    )?[0];
    let has = |n: &String| there.iter().any(|r| r.first() == Some(n));
    let result = |done: Done| {
        done.with("db", names.join(" "))
            .with("db_list", names.clone())
    };
    if state == "absent" {
        let gone: Vec<&String> = names.iter().filter(|n| has(n)).collect();
        if gone.is_empty() {
            return Ok(result(Done::same()));
        }
        let mut done = Done::did(Change::Delete, "would drop it with everything in it");
        done.gone = gone.iter().map(|n| format!("the database {n}")).collect();
        act.consent(&done.gone)?;
        let sql: Vec<String> = gone
            .iter()
            .map(|n| format!("DROP DATABASE {}", name(n)))
            .collect();
        login.work(act, &sql, "dropping the database")?;
        return Ok(result(done.touching(Touched::Other("mysql"))));
    }
    let new: Vec<&String> = names.iter().filter(|n| !has(n)).collect();
    if new.is_empty() {
        return Ok(result(Done::same()));
    }
    let mut tail = String::new();
    if !encoding.is_empty() {
        tail.push_str(&format!(" CHARACTER SET {}", lit(&encoding)));
    }
    if !collation.is_empty() {
        tail.push_str(&format!(" COLLATE {}", lit(&collation)));
    }
    let sql: Vec<String> = new
        .iter()
        .map(|n| format!("CREATE DATABASE {}{tail}", name(n)))
        .collect();
    login.work(act, &sql, "making the database")?;
    Ok(result(
        Done::did(Change::Create, "would make it").touching(Touched::Other("mysql")),
    ))
}

/// What somebody may do, by where they may do it.
type Rights = BTreeMap<String, Vec<String>>;

/// `SELECT (a, b), INSERT` holds two rights and not three.
fn split_rights(line: &str) -> Vec<String> {
    let (mut out, mut word, mut deep) = (Vec::new(), String::new(), 0);
    for c in line.chars() {
        match c {
            '(' => deep += 1,
            ')' => deep -= 1,
            ',' if deep == 0 => {
                out.push(std::mem::take(&mut word));
                continue;
            }
            _ => {}
        }
        word.push(c);
    }
    out.push(word);
    out.iter()
        .map(|w| right(w))
        .filter(|w| !w.is_empty())
        .collect()
}

/// One right under the name both servers understand, columns in order.
fn right(word: &str) -> String {
    let word = word.trim();
    if let Some((verb, columns)) = word.split_once('(') {
        let mut columns: Vec<&str> = columns
            .trim_end_matches(')')
            .split(',')
            .map(|c| c.trim().trim_matches('`'))
            .collect();
        columns.sort_unstable();
        let columns: Vec<String> = columns.iter().map(|c| name(c)).collect();
        return format!("{} ({})", verb.trim().to_uppercase(), columns.join(", "));
    }
    let word = word.to_uppercase();
    match word.as_str() {
        "ALL PRIVILEGES" => "ALL".into(),
        "GRANT OPTION" => "GRANT".into(),
        _ => word,
    }
}

/// MariaDB gave some rights a new name and still takes the old one.
fn renamed(word: &str, maria: bool) -> String {
    match word {
        "REPLICATION CLIENT" if maria => "BINLOG MONITOR".into(),
        "REPLICATION REPLICA" if maria => "REPLICATION SLAVE".into(),
        "DELETE VERSIONING ROWS" if maria => "DELETE HISTORY".into(),
        other => other.into(),
    }
}

/// Read `mydb.*:SELECT,INSERT/other.table:ALL`, or the same as a map.
fn wanted(value: &Value) -> Result<Rights, Bad> {
    let line = match value {
        Value::Object(map) => map
            .iter()
            .map(|(k, v)| format!("{k}:{}", text(v)))
            .collect::<Vec<_>>()
            .join("/"),
        other => text(other),
    };
    let mut out = Rights::new();
    for part in line.trim().split('/') {
        let Some((place, rights)) = part.trim().rsplit_once(':') else {
            return wrong(format!("`{part}` in `priv` does not say what is allowed"));
        };
        let (kind, place) = match place.split_once(' ') {
            Some((k @ ("FUNCTION" | "PROCEDURE"), rest)) => (format!("{k} "), rest),
            _ => (String::new(), place),
        };
        let Some((db, table)) = place.rsplit_once('.') else {
            return wrong(format!(
                "`{place}` in `priv` does not say which database and table"
            ));
        };
        let side = |s: &str| match s.trim().trim_matches('`') {
            "*" => "*".to_string(),
            other => name(other),
        };
        out.insert(
            format!("{kind}{}.{}", side(db), side(table)),
            split_rights(rights),
        );
    }
    Ok(out)
}

/// Read what `SHOW GRANTS` says.
fn granted(rows: &Rows) -> Result<Rights, Bad> {
    let shape = super::filters::regex(
        r#"^GRANT (.+) ON (.+) TO (['`"]).*\3@(['`"]).*\4( IDENTIFIED BY PASSWORD (['`"]).+\6)? ?(.*)"#,
        false,
        false,
    )?;
    let mut out = Rights::new();
    for line in rows.iter().filter_map(|r| r.first()) {
        let Ok(Some(found)) = shape.captures(line) else {
            // A role somebody has, which is not a right by itself.
            if line.starts_with("GRANT ") || line.starts_with("SET DEFAULT ROLE") {
                continue;
            }
            return unsupported(format!("the right `{line}` is not understood (yet)"));
        };
        let get = |n: usize| found.get(n).map_or("", |m| m.as_str());
        let list = out.entry(get(2).to_string()).or_default();
        list.extend(split_rights(get(1)));
        if get(7).contains("WITH GRANT OPTION") {
            list.push("GRANT".into());
        }
    }
    Ok(out)
}

/// The statements that turn the rights somebody has into the wanted ones,
/// next to what they lose by it.
fn rights(
    has: &Rights,
    want: &Rights,
    every: &[String],
    to: &str,
    is_root: bool,
    (append, subtract, maria): (bool, bool, bool),
) -> (Vec<String>, Vec<String>, Vec<String>) {
    let (mut sql, mut gone, mut new) = (Vec::new(), Vec::new(), Vec::new());
    let key = |w: &String| renamed(&w.to_uppercase(), maria);
    let holds = |list: &[String], w: &String| list.iter().any(|h| key(h) == key(w));
    // MySQL 8 spells `ALL` out, one name after the other.
    let is_all = |list: &[String]| {
        holds(list, &"ALL".into()) || (!every.is_empty() && every.iter().all(|e| holds(list, e)))
    };
    let mut take = |place: &str, list: &[String], sql: &mut Vec<String>| {
        let names: Vec<&String> = list
            .iter()
            .filter(|w| !matches!(w.as_str(), "USAGE" | "GRANT"))
            .collect();
        if holds(list, &"GRANT".into()) {
            sql.push(format!("REVOKE GRANT OPTION ON {place} FROM {to}"));
            gone.push(format!("the right to hand on rights on {place} from {to}"));
        }
        if !names.is_empty() {
            let names = names
                .iter()
                .map(|n| n.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            sql.push(format!("REVOKE {names} ON {place} FROM {to}"));
            gone.push(format!("{names} on {place} from {to}"));
        }
    };
    let mut give = |place: &str, list: &[String], sql: &mut Vec<String>| {
        let names: Vec<&str> = list
            .iter()
            .filter(|w| *w != "GRANT")
            .map(String::as_str)
            .collect();
        let names = if names.is_empty() {
            "USAGE".into()
        } else {
            names.join(", ")
        };
        let hand = if holds(list, &"GRANT".into()) {
            " WITH GRANT OPTION"
        } else {
            ""
        };
        sql.push(format!("GRANT {names} ON {place} TO {to}{hand}"));
        new.push(format!("{names}{} on {place}", hand.to_lowercase()));
    };
    if !append && !subtract && !is_root {
        for (place, list) in has {
            if !want.contains_key(place) && !holds(list, &"PROXY".into()) {
                take(place, list, &mut sql);
            }
        }
    }
    for (place, list) in want {
        let none = Vec::new();
        let now = has.get(place).unwrap_or(&none);
        if subtract {
            let less: Vec<String> = list.iter().filter(|w| holds(now, w)).cloned().collect();
            take(place, &less, &mut sql);
            continue;
        }
        let all = holds(list, &"ALL".into());
        let more: Vec<String> = list
            .iter()
            .filter(|w| {
                if *w == "ALL" {
                    !is_all(now)
                } else {
                    !holds(now, w) && !(is_all(now) && *w != "GRANT")
                }
            })
            .filter(|w| *w != "USAGE" || now.is_empty())
            .cloned()
            .collect();
        if !append {
            let less: Vec<String> = now
                .iter()
                .filter(|w| !holds(list, w) && (!all || *w == "GRANT"))
                .cloned()
                .collect();
            take(place, &less, &mut sql);
        }
        if !more.is_empty() {
            give(place, &more, &mut sql);
        }
    }
    (sql, gone, new)
}

pub fn user(act: &Act<'_>, mut g: Given) -> Result<Done, Bad> {
    let login = Login::take(&mut g, act)?;
    // An empty name is somebody too, the one anybody can come in as.
    let Some(name) = g.text(&["name", "user"]) else {
        return wrong("`mysql_user` was given no `name`");
    };
    let host = g
        .text(&["host"])
        .unwrap_or_else(|| "localhost".into())
        .to_lowercase();
    let everywhere = g.flag(&["host_all"]).unwrap_or(false);
    let state = g.text(&["state"]).unwrap_or_else(|| "present".into());
    let password = g.text(&["password"]).filter(|p| !p.is_empty());
    let encrypted = g.flag(&["encrypted"]).unwrap_or(false);
    let privs = g.value(&["priv"]).filter(|p| !text(p).is_empty());
    let append = g.flag(&["append_privs"]).unwrap_or(false);
    let subtract = g.flag(&["subtract_privs"]).unwrap_or(false);
    let update = g
        .text(&["update_password"])
        .unwrap_or_else(|| "always".into());
    let plugin = g.text(&["plugin"]);
    let hash = g.text(&["plugin_hash_string"]);
    let auth = g.text(&["plugin_auth_string"]);
    let locked = g.flag(&["locked"]);
    let tls = match g.value(&["tls_requires"]) {
        None => None,
        Some(Value::Object(map)) if map.is_empty() => None,
        Some(Value::Object(map)) => {
            let keys: Vec<String> = map.keys().map(|k| k.to_uppercase()).collect();
            if keys.iter().any(|k| !matches!(k.as_str(), "SSL" | "X509")) {
                return unsupported(
                    "`tls_requires` with a cipher, an issuer or a subject is not done (yet)",
                );
            }
            Some(if keys.iter().any(|k| k == "X509") {
                "X509"
            } else {
                "SSL"
            })
        }
        Some(_) => return wrong("`tls_requires` is not a map"),
    };
    // Rights are compared without a look at upper and lower case.
    g.skip(&["column_case_sensitive", "force_context"]);
    g.done()?;
    if append && subtract {
        return wrong("`append_privs` and `subtract_privs` do not go together");
    }
    if !matches!(update.as_str(), "always" | "on_create") {
        return unsupported(format!(
            "`update_password` set to {update} in `mysql_user` is not done (yet)"
        ));
    }
    if (hash.is_some() || auth.is_some()) && plugin.is_none() {
        return wrong("a string for a `plugin` needs the `plugin` as well");
    }
    if encrypted
        && password
            .as_ref()
            .is_some_and(|p| p.len() != 41 || !p.starts_with('*'))
    {
        return wrong("`encrypted` is on, and the password is not a hash of MySQL");
    }

    let first = login.ask(
        act,
        &[
            "SELECT VERSION()".into(),
            format!("SELECT Host FROM mysql.user WHERE User = {}", lit(&name)),
        ],
    )?;
    let version = first[0]
        .first()
        .and_then(|r| r.first())
        .cloned()
        .unwrap_or_default();
    let maria = version.to_lowercase().contains("mariadb");
    let hosts: Vec<String> = first[1].iter().filter_map(|r| r.first().cloned()).collect();
    let there = hosts.iter().any(|h| h.eq_ignore_ascii_case(&host));
    let finish = |done: Done| done.with("user", name.clone());

    if state == "absent" {
        let all: Vec<&String> = hosts
            .iter()
            .filter(|h| everywhere || h.eq_ignore_ascii_case(&host))
            .collect();
        if all.is_empty() {
            return Ok(finish(Done::same()));
        }
        let mut done = Done::did(Change::Delete, "would drop the database user");
        done.gone = all
            .iter()
            .map(|h| format!("the database user {}", who(&name, h)))
            .collect();
        act.consent(&done.gone)?;
        let sql: Vec<String> = all
            .iter()
            .map(|h| format!("DROP USER {}", who(&name, h)))
            .collect();
        login.work(act, &sql, "dropping the user")?;
        return Ok(finish(done.touching(Touched::Other("mysql"))));
    }
    if everywhere {
        return unsupported("`host_all` for a user that stays is not done (yet)");
    }

    let me = who(&name, &host);
    // Ansible keeps to this kind of hash for `password`, and so does Molda.
    let native = |p: &String| {
        if encrypted {
            lit(p)
        } else {
            format!("CONCAT('*', UCASE(SHA1(UNHEX(SHA1({})))))", lit(p))
        }
    };
    let want_hash = match &password {
        None => None,
        Some(p) => login.ask(act, &[format!("SELECT {}", native(p))])?[0]
            .first()
            .and_then(|r| r.first().cloned()),
    };
    let by = |verb: &str| -> Option<String> {
        if let Some(h) = &want_hash {
            return Some(if maria {
                format!("{verb} USER {me} IDENTIFIED BY PASSWORD {}", lit(h))
            } else {
                format!(
                    "{verb} USER {me} IDENTIFIED WITH mysql_native_password AS {}",
                    lit(h)
                )
            });
        }
        let plugin = plugin.as_ref()?;
        let p = super::act::word(plugin)?;
        Some(match (&hash, &auth) {
            (Some(h), _) => format!("{verb} USER {me} IDENTIFIED WITH {p} AS {}", lit(h)),
            (None, Some(a)) if p == "pam" => {
                format!("{verb} USER {me} IDENTIFIED WITH {p} USING {}", lit(a))
            }
            (None, Some(a)) if matches!(p, "ed25519" | "parsec") => {
                format!(
                    "{verb} USER {me} IDENTIFIED WITH {p} USING PASSWORD({})",
                    lit(a)
                )
            }
            (None, Some(a)) => format!("{verb} USER {me} IDENTIFIED WITH {p} BY {}", lit(a)),
            (None, None) => format!("{verb} USER {me} IDENTIFIED WITH {p}"),
        })
    };
    if plugin
        .as_ref()
        .is_some_and(|p| super::act::word(p).is_none())
    {
        return wrong("that `plugin` is not a name");
    }
    let mut want = privs.as_ref().map(wanted).transpose()?;
    if let Some(want) = want.as_mut().filter(|_| !subtract) {
        want.entry("*.*".into())
            .or_insert_with(|| vec!["USAGE".into()]);
    }

    let (mut sql, mut words, mut gone) = (Vec::new(), Vec::new(), Vec::new());
    let mut result = Done::same();
    if !there {
        sql.push(by("CREATE").unwrap_or_else(|| format!("CREATE USER {me}")));
        if let Some(want) = want.as_ref().filter(|_| !subtract) {
            let nothing = Rights::from([("*.*".to_string(), vec!["USAGE".to_string()])]);
            sql.extend(rights(&nothing, want, &[], &me, false, (true, false, maria)).0);
        }
        if let Some(tls) = tls {
            sql.push(format!("ALTER USER {me} REQUIRE {tls}"));
        }
        if locked == Some(true) {
            sql.push(format!("ALTER USER {me} ACCOUNT LOCK"));
        }
        result.change = Change::Create;
        words.push("would make the database user".to_string());
    } else {
        let hash_of = if maria {
            "COALESCE(NULLIF(Password, ''), NULLIF(authentication_string, ''), '')"
        } else {
            "COALESCE(authentication_string, '')"
        };
        let mut asked = vec![
            format!(
                "SELECT plugin, HEX({hash_of}) FROM mysql.user WHERE User = {} AND Host = {}",
                lit(&name),
                lit(&host)
            ),
            format!("SHOW GRANTS FOR {me}"),
            format!("SHOW CREATE USER {me}"),
        ];
        if !maria {
            asked.push("SHOW PRIVILEGES".into());
        }
        let now = login.ask(act, &asked)?;
        let field = |n: usize| {
            now[0]
                .first()
                .and_then(|r| r.get(n))
                .cloned()
                .unwrap_or_default()
        };
        let (now_plugin, now_hash) = (field(0), field(1));
        let hex = |t: &str| t.bytes().map(|b| format!("{b:02X}")).collect::<String>();
        if update == "always" {
            let other = match (&want_hash, &plugin) {
                (Some(h), _) => hex(h) != now_hash,
                (None, Some(p)) => {
                    // What the database makes of this text only it can tell, so
                    // it is set again every time, as Ansible does.
                    *p != now_plugin || hash.as_ref().map_or(auth.is_some(), |h| hex(h) != now_hash)
                }
                _ => false,
            };
            if other {
                sql.extend(by("ALTER"));
                words.push("would set the password".into());
            }
        }
        if let Some(want) = &want {
            let every: Vec<String> = now
                .get(3)
                .into_iter()
                .flatten()
                .filter_map(|r| r.first())
                .map(|w| right(w))
                .filter(|w| !matches!(w.as_str(), "USAGE" | "GRANT" | "PROXY"))
                .collect();
            let (more, lost, new) = rights(
                &granted(&now[1])?,
                want,
                &every,
                &me,
                name == "root",
                (append, subtract, maria),
            );
            sql.extend(more);
            if !new.is_empty() {
                words.push(format!("would allow {}", new.join(", ")));
            }
            if !lost.is_empty() {
                words.push(format!("would take away {}", lost.join(", ")));
            }
            gone = lost;
        }
        let about = now[2]
            .first()
            .and_then(|r| r.last())
            .cloned()
            .unwrap_or_default();
        let now_tls = ["X509", "SSL", "NONE"]
            .into_iter()
            .find(|w| about.contains(&format!(" REQUIRE {w}")))
            .filter(|w| *w != "NONE");
        if now_tls.is_none() && about.contains(" REQUIRE ") && !about.contains(" REQUIRE NONE") {
            return unsupported(
                "this database user has a rule for TLS that is not understood (yet)",
            );
        }
        if now_tls != tls {
            sql.push(format!("ALTER USER {me} REQUIRE {}", tls.unwrap_or("NONE")));
            words.push("would change what it needs for TLS".into());
        }
        if let Some(want) = locked.filter(|l| *l != about.contains("ACCOUNT LOCK")) {
            sql.push(format!(
                "ALTER USER {me} ACCOUNT {}",
                if want { "LOCK" } else { "UNLOCK" }
            ));
            words.push(
                if want {
                    "would lock it"
                } else {
                    "would unlock it"
                }
                .into(),
            );
        }
        if sql.is_empty() {
            return Ok(finish(Done::same().with("password_changed", false)));
        }
        result.change = if gone.is_empty() {
            Change::Update
        } else {
            Change::Delete
        };
    }
    result.why = Some(words.join(", "));
    result.gone = gone;
    act.consent(&result.gone)?;
    login.work(act, &sql, "changing the user")?;
    Ok(finish(result.touching(Touched::Other("mysql"))))
}

pub fn variables(act: &Act<'_>, mut g: Given) -> Result<Done, Bad> {
    let login = Login::take(&mut g, act)?;
    let name = g.need(&["variable"])?;
    let value = g.text(&["value"]);
    g.only("mode", &json!("global"))?;
    g.done()?;
    if !name
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '.')
    {
        return wrong(format!("`{name}` is not a variable of MySQL"));
    }
    let rows = &login.ask(
        act,
        &[format!(
            "SHOW GLOBAL VARIABLES WHERE Variable_name = {}",
            lit(&name)
        )],
    )?[0];
    let Some(now) = rows.first().and_then(|r| r.get(1)).cloned() else {
        return wrong(format!("the database has no variable {name}"));
    };
    let Some(want) = value else {
        return Ok(Done::same().with("msg", now));
    };
    let on = |v: &str| match v.to_ascii_lowercase().as_str() {
        "on" | "1" | "true" | "yes" => Some(true),
        "off" | "0" | "false" | "no" => Some(false),
        _ => None,
    };
    let number = |v: &str| v.parse::<f64>().ok();
    let same = if matches!(now.as_str(), "ON" | "OFF") {
        on(&now) == on(&want)
    } else {
        now == want || (number(&now).is_some() && number(&now) == number(&want))
    };
    if same {
        return Ok(Done::same().with("msg", "Variable is already set to requested value."));
    }
    let said = match (now.as_str(), on(&want)) {
        ("ON" | "OFF", Some(yes)) => if yes { "ON" } else { "OFF" }.to_string(),
        _ if number(&want).is_some() => want.clone(),
        _ => lit(&want),
    };
    let quoted_name: Vec<String> = name.split('.').map(self::name).collect();
    login.work(
        act,
        &[format!("SET GLOBAL {} = {said}", quoted_name.join("."))],
        "setting the variable",
    )?;
    Ok(Done::did(Change::Update, format!("it is {now} now")).touching(Touched::Other("mysql")))
}

/// Which version it is, in numbers, and whether it is MariaDB.
fn version(text: &str) -> ((u32, u32, u32), bool) {
    let mut n = text
        .split(|c: char| !c.is_ascii_digit())
        .map(|p| p.parse().unwrap_or(0));
    let mut next = || n.next().unwrap_or(0);
    (
        (next(), next(), next()),
        text.to_lowercase().contains("mariadb"),
    )
}

pub fn replication(act: &Act<'_>, mut g: Given) -> Result<Done, Bad> {
    let login = Login::take(&mut g, act)?;
    let mode = g.text(&["mode"]).unwrap_or_else(|| "getreplica".into());
    let name = g.text(&["connection_name"]);
    let channel = g.text(&["channel"]);
    let must = g.flag(&["fail_on_error"]).unwrap_or(false);
    // The word both servers used first, and whether it is text.
    let mut set: Vec<(&str, String)> = Vec::new();
    for (word, names, is_text) in [
        ("MASTER_HOST", ["primary_host", "master_host"], true),
        ("MASTER_USER", ["primary_user", "master_user"], true),
        (
            "MASTER_PASSWORD",
            ["primary_password", "master_password"],
            true,
        ),
        ("MASTER_PORT", ["primary_port", "master_port"], false),
        (
            "MASTER_CONNECT_RETRY",
            ["primary_connect_retry", "master_connect_retry"],
            false,
        ),
        (
            "MASTER_LOG_FILE",
            ["primary_log_file", "master_log_file"],
            true,
        ),
        (
            "MASTER_LOG_POS",
            ["primary_log_pos", "master_log_pos"],
            false,
        ),
        ("MASTER_DELAY", ["primary_delay", "master_delay"], false),
        ("RELAY_LOG_FILE", ["relay_log_file", "relay_log_file"], true),
        ("RELAY_LOG_POS", ["relay_log_pos", "relay_log_pos"], false),
        ("MASTER_SSL_CA", ["primary_ssl_ca", "master_ssl_ca"], true),
        (
            "MASTER_SSL_CAPATH",
            ["primary_ssl_capath", "master_ssl_capath"],
            true,
        ),
        (
            "MASTER_SSL_CERT",
            ["primary_ssl_cert", "master_ssl_cert"],
            true,
        ),
        (
            "MASTER_SSL_KEY",
            ["primary_ssl_key", "master_ssl_key"],
            true,
        ),
        (
            "MASTER_SSL_CIPHER",
            ["primary_ssl_cipher", "master_ssl_cipher"],
            true,
        ),
    ] {
        if is_text {
            set.extend(g.text(&names).map(|v| (word, lit(&v))));
        } else {
            set.extend(g.number(&names)?.map(|v| (word, v.to_string())));
        }
    }
    for (word, names) in [
        ("MASTER_SSL", ["primary_ssl", "master_ssl"]),
        (
            "MASTER_SSL_VERIFY_SERVER_CERT",
            ["primary_ssl_verify_server_cert"; 2],
        ),
    ] {
        set.extend(g.flag(&names).map(|v| (word, u8::from(v).to_string())));
    }
    if g.flag(&["primary_auto_position", "master_auto_position"]) == Some(true) {
        set.push(("MASTER_AUTO_POSITION", "1".into()));
    }
    let gtid = g.text(&["primary_use_gtid", "master_use_gtid"]);
    g.done()?;

    let said = login.ask(act, &["SELECT VERSION()".into()])?;
    let (now, maria) = version(
        said[0]
            .first()
            .and_then(|r| r.first())
            .map_or("", String::as_str),
    );
    let replica = if now >= if maria { (10, 5, 1) } else { (8, 0, 22) } {
        "REPLICA"
    } else {
        "SLAVE"
    };
    let new = !maria && now >= (8, 2, 0);
    let one = name
        .as_ref()
        .map_or(String::new(), |n| format!(" {}", lit(n)));
    let tail = channel
        .as_ref()
        .map_or(String::new(), |c| format!(" FOR CHANNEL {}", lit(c)));

    if matches!(mode.as_str(), "getreplica" | "getprimary") {
        let (ask, key, title) = if mode == "getreplica" {
            (
                format!("SHOW {replica}{one} STATUS{tail}"),
                "Is_Replica",
                "replica",
            )
        } else if new {
            ("SHOW BINARY LOG STATUS".into(), "Is_Primary", "primary")
        } else {
            ("SHOW MASTER STATUS".into(), "Is_Primary", "primary")
        };
        // This one needs the names of the columns as well.
        let heard = act
            .ask(
                &login
                    .script(&format!("{ask};\n"))
                    .replace(" --skip-column-names", ""),
            )?
            .must("asking about replication")?;
        let mut lines = heard
            .out
            .lines()
            .map(|l| l.split('\t').map(plain).collect::<Vec<_>>());
        let status = lines.next().zip(lines.next());
        let mut done = Done::same().with(key, status.is_some());
        match status {
            None => done = done.with("msg", format!("Server is not configured as mysql {title}")),
            Some((names, values)) => {
                for (name, value) in names.into_iter().zip(values) {
                    let value = match value.parse::<i64>() {
                        Ok(n) if n.to_string() == value => json!(n),
                        _ if value == "NULL" => Value::Null,
                        _ => json!(value),
                    };
                    done.result.insert(name, value);
                }
            }
        }
        return Ok(done);
    }
    let touched = |done: Done| Ok(done.touching(Touched::Other("mysql")));
    if matches!(mode.as_str(), "changeprimary" | "changereplication") {
        if let Some(gtid) = gtid {
            let word = match gtid.as_str() {
                "disabled" => "no",
                "replica_pos" if replica == "SLAVE" => "slave_pos",
                "current_pos" | "replica_pos" => gtid.as_str(),
                _ => return wrong(format!("`primary_use_gtid` can not be {gtid}")),
            };
            set.push(("MASTER_USE_GTID", word.into()));
        }
        if set.is_empty() {
            return wrong("`mysql_replication` was told to change the primary and not to what");
        }
        let new = new || mode == "changereplication";
        let words: Vec<String> = set
            .iter()
            .map(|(word, value)| {
                let word = if new {
                    word.replacen("MASTER_", "SOURCE_", 1)
                } else {
                    word.to_string()
                };
                format!("{word}={value}")
            })
            .collect();
        let head = if new {
            "CHANGE REPLICATION SOURCE".into()
        } else {
            format!("CHANGE MASTER{one}")
        };
        login.work(
            act,
            &[format!("{head} TO {}{tail}", words.join(", "))],
            "changing the primary",
        )?;
        // The database can not be asked for the password it has, so this is
        // done every time, as Ansible does.
        return touched(Done::did(
            Change::Update,
            "would follow the primary that is given",
        ));
    }
    let (sql, why, loses) = match mode.as_str() {
        "startreplica" => (
            format!("START {replica}{one}{tail}"),
            "would start following",
            None,
        ),
        "stopreplica" => (
            format!("STOP {replica}{one}{tail}"),
            "would stop following",
            None,
        ),
        "resetreplica" => (
            format!("RESET {replica}{one}{tail}"),
            "would forget how far it got",
            Some("the place of the replica in the log"),
        ),
        "resetreplicaall" => (
            format!("RESET {replica}{one} ALL{tail}"),
            "would forget its primary",
            Some("everything the replica knows about its primary"),
        ),
        "resetprimary" => (
            if new {
                "RESET BINARY LOGS AND GTIDS"
            } else {
                "RESET MASTER"
            }
            .to_string(),
            "would remove the binary logs",
            Some("the binary logs of the database"),
        ),
        other => return wrong(format!("`mysql_replication` knows no mode `{other}`")),
    };
    let mut done = Done::did(
        if loses.is_some() {
            Change::Delete
        } else {
            Change::Update
        },
        why,
    );
    done.gone = loses.iter().map(ToString::to_string).collect();
    act.consent(&done.gone)?;
    match login.work(act, &[sql], "talking about replication") {
        // It may be so already, and Ansible only cares when it is told to.
        Err(Bad::Wrong(why)) if !must => Ok(Done::same().with("msg", why)),
        Err(e) => Err(e),
        Ok(()) => touched(done),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(line: &str) -> Vec<String> {
        vec![line.to_string()]
    }

    #[test]
    fn reads_rights_the_way_both_sides_write_them() {
        let has = granted(&vec![
            row("GRANT USAGE ON *.* TO `app`@`localhost`"),
            row("GRANT SELECT, INSERT (`b`, `a`) ON `shop`.`items` TO `app`@`localhost`"),
            row("GRANT ALL PRIVILEGES ON `my_db`.* TO `app`@`localhost` WITH GRANT OPTION"),
            row("GRANT `role`@`%` TO `app`@`localhost`"),
        ])
        .expect("it reads");
        let want = wanted(&json!(
            "*.*:USAGE/shop.items:insert(a,b),select/my_db.*:ALL,GRANT"
        ))
        .expect("it reads");
        let (sql, gone, _) = rights(&has, &want, &[], "x", false, (false, false, false));
        assert_eq!((sql, gone), (vec![], vec![]));
    }

    #[test]
    fn takes_and_gives_only_the_difference() {
        let has = granted(&vec![
            row("GRANT USAGE ON *.* TO `a`@`h`"),
            row("GRANT SELECT, DROP ON `d`.* TO `a`@`h`"),
            row("GRANT SELECT ON `old`.* TO `a`@`h`"),
        ])
        .expect("it reads");
        let want = wanted(&json!({"d.*": "SELECT,INSERT", "*.*": "USAGE"})).expect("it reads");
        let (sql, gone, _) = rights(&has, &want, &[], "'a'@'h'", false, (false, false, false));
        assert_eq!(
            sql,
            [
                "REVOKE SELECT ON `old`.* FROM 'a'@'h'",
                "REVOKE DROP ON `d`.* FROM 'a'@'h'",
                "GRANT INSERT ON `d`.* TO 'a'@'h'"
            ]
        );
        assert_eq!(gone.len(), 2);
        let (sql, gone, _) = rights(&has, &want, &[], "x", false, (true, false, false));
        assert_eq!((sql.len(), gone.len()), (1, 0));
    }

    #[test]
    fn knows_all_when_it_is_spelled_out() {
        let every = ["SELECT".to_string(), "BACKUP_ADMIN".to_string()];
        let has = granted(&vec![
            row("GRANT SELECT ON *.* TO `r`@`h` WITH GRANT OPTION"),
            row("GRANT BACKUP_ADMIN ON *.* TO `r`@`h` WITH GRANT OPTION"),
        ])
        .expect("it reads");
        let want = wanted(&json!("*.*:ALL,GRANT")).expect("it reads");
        assert!(
            rights(&has, &want, &every, "x", false, (false, false, false))
                .0
                .is_empty()
        );
        assert_eq!(
            rights(
                &has,
                &want,
                &["FILE".into()],
                "x",
                false,
                (false, false, false)
            )
            .0,
            ["GRANT ALL ON *.* TO x"]
        );
    }

    #[test]
    fn reads_the_version() {
        assert_eq!(version("8.4.7-0ubuntu0.24.04.1"), ((8, 4, 7), false));
        assert_eq!(version("10.11.14-MariaDB-0+deb12u2"), ((10, 11, 14), true));
    }

    #[test]
    fn nothing_gets_out_of_a_piece_of_text() {
        assert_eq!(lit("a'; DROP \\"), "'a''; DROP \\\\'");
        assert_eq!(name("a`b"), "`a``b`");
    }
}
