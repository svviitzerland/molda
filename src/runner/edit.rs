//! Changing the text of a file, worked out here and not on the server. The
//! rules are Ansible's own, down to the odd ones, so the same playbook gives
//! the same file.

use super::filters::{expand, regex, replace_all};
use super::jinja::{Bad, unsupported, wrong};
use fancy_regex::Regex;

fn hit(re: &Regex, line: &str) -> Result<bool, Bad> {
    re.is_match(line)
        .map_err(|e| Bad::Wrong(format!("the pattern gave up. {e}")))
}

fn split(body: &str) -> Vec<String> {
    body.split_inclusive('\n').map(str::to_string).collect()
}

fn bare(line: &str) -> &str {
    line.trim_end_matches(['\r', '\n'])
}

/// Where a line goes when nothing in the file matches it.
#[derive(Clone, Debug, Default)]
pub struct Spot {
    pub after: Option<String>,
    pub before: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct Line {
    pub line: String,
    pub regexp: Option<String>,
    pub search: Option<String>,
    pub spot: Spot,
    pub backrefs: bool,
    pub first: bool,
}

impl Line {
    /// The file with the line in it.
    pub fn present(&self, body: &str) -> Result<String, Bad> {
        let mut lines = split(body);
        let line = &self.line;
        let ended = format!("{line}\n");
        let re = self
            .regexp
            .as_ref()
            .map(|p| regex(p, false, false))
            .transpose()?;
        let after = self.spot.after.as_deref();
        let before = self.spot.before.as_deref();
        let place = match (after, before) {
            (Some(p), _) if p != "BOF" && p != "EOF" => Some(regex(p, false, false)?),
            (None | Some("BOF" | "EOF"), Some(p)) if p != "BOF" => Some(regex(p, false, false)?),
            _ => None,
        };

        let mut found = None;
        for (i, one) in lines.iter().enumerate() {
            let yes = match (&re, &self.search) {
                (Some(re), _) => hit(re, one)?,
                (None, Some(part)) => one.contains(part.as_str()),
                _ => false,
            };
            if yes {
                found = Some(i);
                if self.first {
                    break;
                }
            }
        }
        if let Some(i) = found {
            let new = match (&re, self.backrefs) {
                (Some(re), true) => {
                    let got = re
                        .captures(lines[i].as_str())
                        .ok()
                        .flatten()
                        .map_or_else(|| wrong("the pattern gave up"), Ok)?;
                    expand(line, &got)?
                }
                _ => line.clone(),
            };
            lines[i] = if new.ends_with('\n') {
                new
            } else {
                format!("{new}\n")
            };
            return Ok(lines.concat());
        }

        let (mut exact, mut near) = (None, None);
        for (i, one) in lines.iter().enumerate() {
            if bare(one) == line {
                exact = Some(i);
            } else if let Some(place) = &place {
                if hit(place, one)? {
                    near = Some(if after.is_some() { i + 1 } else { i });
                    if self.first {
                        break;
                    }
                }
            }
        }
        if let Some(i) = exact {
            lines[i] = ended;
        } else if self.backrefs {
            // Nothing matched, so there is nothing to refer back to.
        } else if before == Some("BOF") || after == Some("BOF") {
            lines.insert(0, ended);
        } else {
            match near.filter(|_| after != Some("EOF")) {
                Some(i) => {
                    if i == lines.len() {
                        if let Some(last) = lines.last_mut().filter(|l| !l.ends_with('\n')) {
                            last.push('\n');
                        }
                    }
                    lines.insert(i, ended);
                }
                None => {
                    if lines.last().is_some_and(|l| !l.ends_with(['\n', '\r'])) {
                        lines.push("\n".into());
                    }
                    lines.push(ended);
                }
            }
        }
        Ok(lines.concat())
    }

    /// The file without it, and how many lines went.
    pub fn absent(&self, body: &str) -> Result<(String, usize), Bad> {
        let re = self
            .regexp
            .as_ref()
            .map(|p| regex(p, false, false))
            .transpose()?;
        let mut out = String::new();
        let mut gone = 0;
        for one in split(body) {
            let yes = match (&re, &self.search) {
                (Some(re), _) => hit(re, &one)?,
                (None, Some(part)) => one.contains(part.as_str()),
                _ => bare(&one) == self.line,
            };
            if yes {
                gone += 1;
            } else {
                out.push_str(&one);
            }
        }
        Ok((out, gone))
    }
}

/// `blockinfile`. An empty block, or one that should go, leaves nothing.
pub fn block(body: &str, block: &str, start: &str, end: &str, spot: &Spot) -> Result<String, Bad> {
    let mut lines = split(body);
    let (start, end) = (format!("{start}\n"), format!("{end}\n"));
    let mut new = Vec::new();
    if !block.is_empty() {
        new.push(start.clone());
        new.extend(split(block));
        if let Some(last) = new.last_mut().filter(|l| !l.ends_with('\n')) {
            last.push('\n');
        }
        new.push(end.clone());
    }
    let from = lines.iter().rposition(|l| *l == start);
    let to = lines.iter().rposition(|l| *l == end);
    let at = match (from, to) {
        (Some(a), Some(b)) => {
            let (a, b) = (a.min(b), a.max(b));
            lines.drain(a..=b);
            a
        }
        _ => {
            let (after, before) = (spot.after.as_deref(), spot.before.as_deref());
            let place = match (after, before) {
                (Some("EOF") | None, None) => None,
                (Some(p), _) if p != "EOF" => Some(regex(p, false, false)?),
                (_, Some("BOF")) => None,
                (_, Some(p)) => Some(regex(p, false, false)?),
                _ => None,
            };
            match place {
                Some(place) => {
                    let mut at = None;
                    for (i, one) in lines.iter().enumerate() {
                        if hit(&place, one)? {
                            at = Some(if after.is_some() { i + 1 } else { i });
                        }
                    }
                    at.unwrap_or(lines.len())
                }
                None if before == Some("BOF") => 0,
                None => lines.len(),
            }
        }
    };
    if at > 0 && !lines[at - 1].ends_with('\n') {
        lines[at - 1].push('\n');
    }
    lines.splice(at..at, new);
    Ok(lines.concat())
}

/// The `replace` module.
pub fn replace(
    body: &str,
    pattern: &str,
    with: &str,
    after: Option<&str>,
    before: Option<&str>,
) -> Result<String, Bad> {
    let (from, to) = match (after, before) {
        (None, None) => (0, body.len()),
        (after, before) => {
            let part = if before.is_some() {
                "(?P<subsection>.*?)"
            } else {
                "(?P<subsection>.*)"
            };
            let part = if after.is_none() {
                "(?P<subsection>.*)"
            } else {
                part
            };
            let shape = format!("(?s){}{part}{}", after.unwrap_or(""), before.unwrap_or(""));
            let found = regex(&shape, false, false)?
                .captures(body)
                .map_err(|e| Bad::Wrong(format!("the pattern gave up. {e}")))?
                .and_then(|c| c.name("subsection").map(|m| (m.start(), m.end())));
            match found {
                Some(at) => at,
                None => return Ok(body.to_string()),
            }
        }
    };
    let (new, _) = replace_all(&regex(pattern, false, true)?, &body[from..to], with, 0)?;
    Ok(format!("{}{new}{}", &body[..from], &body[to..]))
}

/// A mode as a playbook writes it, worked out against the one that is there.
/// Keep one setting of an ini file, or take one out.
pub fn ini(
    body: &str,
    section: &str,
    option: Option<&str>,
    value: Option<&str>,
    absent: bool,
    tight: bool,
) -> Result<String, Bad> {
    let mut lines = split(body);
    let shut = |l: &str| {
        let inner = l.strip_prefix('[')?.split(']').next()?;
        l.contains(']').then(|| inner.trim().to_string())
    };
    // What stands before the first heading belongs to no section.
    let from = if section.is_empty() {
        Some(0)
    } else {
        lines
            .iter()
            .position(|l| shut(l).as_deref() == Some(section.trim()))
    };
    let sep = if tight { "=" } else { " = " };
    let new = |option: &str| format!("{option}{sep}{}\n", value.unwrap_or(""));
    let Some(from) = from else {
        if !absent {
            lines.push(format!("[{section}]\n"));
            lines.extend(option.map(new));
        }
        return Ok(lines.concat());
    };
    let first = if section.is_empty() { 0 } else { from + 1 };
    let to = lines[first..]
        .iter()
        .position(|l| l.starts_with('['))
        .map_or(lines.len(), |n| first + n);
    // Whether a line sets this option, and whether it is switched off.
    let sets = |line: &str, option: &str| -> Option<(bool, bool)> {
        let line = line.trim_end_matches('\n').trim_start_matches([' ', '\t']);
        let bare = line.strip_prefix(['#', ';']);
        let rest = bare
            .unwrap_or(line)
            .trim_start_matches([' ', '\t'])
            .strip_prefix(option)?
            .trim_start_matches([' ', '\t']);
        (rest.is_empty() || rest.starts_with('=')).then_some((bare.is_some(), !rest.is_empty()))
    };
    let Some(option) = option else {
        if absent {
            lines.drain(from..to);
        }
        return Ok(lines.concat());
    };
    let mut part: Vec<String> = lines[first..to].to_vec();
    if absent {
        part.retain(|l| !matches!(sets(l, option), Some((false, _))));
    } else {
        let mut hits: Vec<usize> = (0..part.len())
            .filter(|i| matches!(sets(&part[*i], option), Some((off, has)) if has || !off))
            .collect();
        // A line that is right already is the one to keep.
        let right = hits.iter().position(|i| {
            let (_, v) = part[*i].split_once('=').unwrap_or(("", ""));
            Some(v.trim()) == value && part[*i].contains('=')
        });
        if hits.is_empty() {
            let blank = |l: &String| l.trim().is_empty() || l.trim_start().starts_with(['#', ';']);
            let at = part.iter().rposition(|l| !blank(l)).map_or(0, |i| i + 1);
            part.insert(at, new(option));
        } else {
            part[hits[right.unwrap_or(0)]] = new(option);
            hits.remove(right.unwrap_or(0));
            for i in hits.into_iter().rev() {
                part.remove(i);
            }
        }
    }
    lines.splice(first..to, part);
    Ok(lines.concat())
}

/// One line of `/etc/fstab`.
pub struct Mount {
    pub src: String,
    pub path: String,
    pub kind: String,
    pub opts: String,
    pub dump: String,
    pub pass: String,
}

/// Keep one line of `/etc/fstab`, or take it out.
pub fn fstab(body: &str, want: &Mount, remove: bool) -> String {
    let safe = |t: &str| {
        t.replace('\\', "\\134")
            .replace(' ', "\\040")
            .replace('&', "\\046")
    };
    let full = [
        &want.src, &want.path, &want.kind, &want.opts, &want.dump, &want.pass,
    ]
    .map(|t| safe(t));
    let (mut out, mut seen) = (String::new(), false);
    for line in split(body) {
        let line = if line.ends_with('\n') {
            line
        } else {
            format!("{line}\n")
        };
        let mut fields: Vec<&str> = line
            .split('#')
            .next()
            .unwrap_or("")
            .split_whitespace()
            .collect();
        let fits = (4..=6).contains(&fields.len());
        fields.resize(6, "0");
        // Swap has no place of its own, so there it is about what it is.
        let swap = fields[1] == "none" && fields[2] == "swap" && fields[0] != want.src;
        if !fits || fields[1] != full[1] || swap {
            out.push_str(&line);
            continue;
        }
        seen = true;
        if remove {
            continue;
        }
        if fields.iter().zip(&full).all(|(a, b)| a == b) {
            out.push_str(&line);
        } else {
            out.push_str(&(full.join(" ") + "\n"));
        }
    }
    if !remove && !seen {
        out.push_str(&(full.join(" ") + "\n"));
    }
    // Nothing to do is really nothing, down to the last line end.
    if remove && !seen {
        body.to_string()
    } else {
        out
    }
}

/// What is mounted on a path, read from `/proc/self/mountinfo`. A bind mount
/// says which folder it shows.
pub fn mounted(info: &str, path: &str) -> Option<String> {
    let clean = |t: &str| {
        t.replace("\\040", " ")
            .replace("\\011", "\t")
            .replace("\\134", "\\")
    };
    struct One {
        id: String,
        parent: String,
        root: String,
        at: String,
        src: String,
    }
    let all: Vec<One> = info
        .lines()
        .filter_map(|l| {
            let (front, back) = l.split_once(" - ")?;
            let f: Vec<&str> = front.split_whitespace().collect();
            let src = back.split_whitespace().nth(1)?;
            Some(One {
                id: f.first()?.to_string(),
                parent: f.get(1)?.to_string(),
                root: clean(f.get(3)?),
                at: clean(f.get(4)?),
                src: clean(src),
            })
        })
        .collect();
    // The last one on a path is the one that shows.
    let this = all
        .iter()
        .rev()
        .find(|m| m.at == path.trim_end_matches('/') || m.at == path)?;
    if this.root == "/" {
        return Some(this.src.clone());
    }
    let from = all
        .iter()
        .find(|m| m.id == this.parent && m.id != this.id)?;
    let root = this
        .root
        .strip_prefix(from.root.as_str())
        .filter(|_| from.root.len() > 1)
        .unwrap_or(&this.root);
    Some(if from.at == "/" {
        root.to_string()
    } else {
        format!("{}{root}", from.at)
    })
}

/// One line of a file with limits, `domain type item value`.
pub fn limit(
    body: &str,
    key: [&str; 3],
    value: &str,
    comment: &str,
    (most, least): (bool, bool),
) -> String {
    let (mut out, mut seen) = (String::new(), false);
    let line = |value: &str, comment: &str| {
        let tail = if comment.is_empty() {
            String::new()
        } else {
            format!("\t#{comment}")
        };
        format!("{}\t{}\t{}\t{value}{tail}\n", key[0], key[1], key[2])
    };
    let size = |v: &str| match v {
        "unlimited" | "infinity" | "-1" if !matches!(key[2], "nice" | "priority") => i64::MAX,
        v => v.parse().unwrap_or(0),
    };
    for old in split(body) {
        let (front, said) = old
            .trim_end()
            .split_once('#')
            .unwrap_or((old.trim_end(), ""));
        let fields: Vec<&str> = front.split_whitespace().collect();
        if fields.len() != 4 || fields[..3] != key {
            out.push_str(&old);
            continue;
        }
        seen = true;
        let now = fields[3];
        let keep = value == now
            || (most && size(now) >= size(value))
            || (least && size(now) <= size(value));
        if keep {
            out.push_str(&old);
        } else {
            out.push_str(&line(
                value,
                if comment.is_empty() { said } else { comment },
            ));
        }
    }
    if !seen {
        if !out.is_empty() && !out.ends_with('\n') {
            out.push('\n');
        }
        out.push_str(&line(value, comment));
    }
    out
}

pub fn mode(want: &str, now: u32, folder: bool) -> Result<u32, Bad> {
    if !want.is_empty() && want.bytes().all(|b| (b'0'..=b'7').contains(&b)) {
        return u32::from_str_radix(want, 8)
            .map_err(|_| Bad::Wrong(format!("{want} is not a mode")));
    }
    let mut mode = now & 0o7777;
    for part in want.split(',') {
        let Some(at) = part.find(['+', '-', '=']) else {
            return wrong(format!("`{want}` is not a mode"));
        };
        let (who, mut rest) = part.split_at(at);
        if who.is_empty() {
            return unsupported(format!(
                "the mode `{want}` leans on the umask, which is not done (yet)"
            ));
        }
        let who = who.replace('a', "ugo");
        while !rest.is_empty() {
            let op = rest.as_bytes()[0];
            rest = &rest[1..];
            let end = rest.find(['+', '-', '=']).unwrap_or(rest.len());
            let perms = &rest[..end];
            rest = &rest[end..];
            for user in who.chars() {
                let (shift, special) = match user {
                    'u' => (6, 0o4000),
                    'g' => (3, 0o2000),
                    'o' => (0, 0o1000),
                    _ => return wrong(format!("`{want}` is not a mode")),
                };
                let mut bits = 0;
                for p in perms.chars() {
                    bits |= match p {
                        'r' => 4 << shift,
                        'w' => 2 << shift,
                        'x' => 1 << shift,
                        'X' if folder || mode & 0o111 != 0 => 1 << shift,
                        'X' => 0,
                        's' if user != 'o' => special,
                        't' if user == 'o' => special,
                        's' | 't' => 0,
                        _ => return unsupported(format!("the mode `{want}` is not read (yet)")),
                    };
                }
                match op {
                    b'+' => mode |= bits,
                    b'-' => mode &= !bits,
                    _ => mode = mode & !(7 << shift | special) | bits,
                }
            }
        }
    }
    Ok(mode)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_one_line_of_the_fstab() {
        let body =
            "# disks\nUUID=1 / ext4 defaults 0 1\ntmpfs /tmp tmpfs rw\n/dev/a none swap sw 0 0\n";
        let mut want = Mount {
            src: "tmpfs".into(),
            path: "/tmp".into(),
            kind: "tmpfs".into(),
            opts: "rw".into(),
            dump: "0".into(),
            pass: "0".into(),
        };
        assert_eq!(fstab(body, &want, false), body);
        want.opts = "rw,noexec".into();
        assert_eq!(
            fstab(body, &want, false),
            body.replace("tmpfs /tmp tmpfs rw\n", "tmpfs /tmp tmpfs rw,noexec 0 0\n")
        );
        assert_eq!(
            fstab(body, &want, true),
            body.replace("tmpfs /tmp tmpfs rw\n", "")
        );
        want.path = "/my data".into();
        assert!(fstab(body, &want, false).ends_with("tmpfs /my\\040data tmpfs rw,noexec 0 0\n"));
        let swap = Mount {
            src: "/dev/b".into(),
            path: "none".into(),
            kind: "swap".into(),
            opts: "sw".into(),
            dump: "0".into(),
            pass: "0".into(),
        };
        assert_eq!(fstab(body, &swap, true), body);
    }

    #[test]
    fn knows_what_is_mounted() {
        let info = "22 1 8:1 / / rw - ext4 /dev/sda1 rw\n30 22 0:5 / /proc rw - proc proc rw\n40 22 8:1 /srv/a /mnt/a\\040b rw - ext4 /dev/sda1 rw\n";
        assert_eq!(mounted(info, "/proc").as_deref(), Some("proc"));
        assert_eq!(mounted(info, "/mnt/a b").as_deref(), Some("/srv/a"));
        assert_eq!(mounted(info, "/mnt"), None);
    }

    #[test]
    fn keeps_one_limit() {
        let body = "# limits\n* soft core 0 # why\n* hard nofile 1024\n";
        let go =
            |value: &str, how: (bool, bool)| limit(body, ["*", "hard", "nofile"], value, "", how);
        assert_eq!(go("1024", (false, false)), body);
        assert_eq!(
            go("9", (false, false)),
            body.replace("* hard nofile 1024", "*\thard\tnofile\t9")
        );
        assert_eq!(go("9", (true, false)), body);
        assert!(go("unlimited", (true, false)).ends_with("\tunlimited\n"));
        assert_eq!(
            limit("", ["*", "hard", "core"], "0", "no dumps", (false, false)),
            "*\thard\tcore\t0\t#no dumps\n"
        );
    }

    #[test]
    fn keeps_a_setting_of_an_ini_file() {
        let file = "top = 1\n[a]\nx=1\n; y = 2\n\n[b]\nx=3\n";
        let go = |s: &str, o: Option<&str>, v: Option<&str>, absent: bool| {
            ini(file, s, o, v, absent, true).expect("it edits")
        };
        assert_eq!(go("b", Some("x"), Some("3"), false), file);
        assert_eq!(
            go("a", Some("y"), Some("5"), false),
            "top = 1\n[a]\nx=1\ny=5\n\n[b]\nx=3\n"
        );
        assert_eq!(
            go("a", Some("z"), Some("5"), false),
            "top = 1\n[a]\nx=1\nz=5\n; y = 2\n\n[b]\nx=3\n"
        );
        assert_eq!(
            go("c", Some("z"), Some("5"), false),
            format!("{file}[c]\nz=5\n")
        );
        assert_eq!(go("a", None, None, true), "top = 1\n[b]\nx=3\n");
        assert_eq!(
            go("a", Some("x"), None, true),
            "top = 1\n[a]\n; y = 2\n\n[b]\nx=3\n"
        );
        assert_eq!(
            go("", Some("top"), Some("2"), false),
            "top=2\n[a]\nx=1\n; y = 2\n\n[b]\nx=3\n"
        );
    }

    fn line(line: &str, regexp: Option<&str>) -> Line {
        Line {
            line: line.into(),
            regexp: regexp.map(str::to_string),
            ..Line::default()
        }
    }

    #[test]
    fn puts_a_line_in_the_way_ansible_does() {
        let on = |l: &Line, body: &str| l.present(body).expect("it edits");
        assert_eq!(on(&line("b", None), "a\n"), "a\nb\n");
        assert_eq!(on(&line("b", None), "a"), "a\nb\n");
        assert_eq!(on(&line("a", None), "a\nb\n"), "a\nb\n");
        assert_eq!(
            on(&line("x=2", Some("^x=")), "x=1\ny\nx=0\n"),
            "x=1\ny\nx=2\n",
            "the last match wins"
        );
        assert_eq!(
            on(&line("x=2", Some("^#x=")), "x=2\n"),
            "x=2\n",
            "already there, so not twice"
        );

        let mut near = line("new", None);
        near.spot.after = Some("^\\[a\\]".into());
        assert_eq!(on(&near, "[a]\nold\n"), "[a]\nnew\nold\n");
        assert_eq!(on(&near, "nothing\n"), "nothing\nnew\n");
        near.spot = Spot {
            after: None,
            before: Some("^old".into()),
        };
        assert_eq!(on(&near, "[a]\nold\n"), "[a]\nnew\nold\n");

        let mut back = line("\\1=9", Some("^(x)=\\d"));
        back.backrefs = true;
        assert_eq!(on(&back, "x=1\n"), "x=9\n");
        assert_eq!(on(&back, "y=1\n"), "y=1\n");
    }

    #[test]
    fn takes_a_line_out() {
        assert_eq!(
            line("", Some("^x"))
                .absent("x1\ny\nx2\n")
                .expect("it edits"),
            ("y\n".into(), 2)
        );
        assert_eq!(
            line("y", None).absent("x\ny\n").expect("it edits"),
            ("x\n".into(), 1)
        );
    }

    #[test]
    fn keeps_a_block_between_its_marks() {
        let put = |body: &str, inner: &str| {
            block(body, inner, "# BEGIN", "# END", &Spot::default()).expect("it edits")
        };
        let one = put("a", "x\ny");
        assert_eq!(one, "a\n# BEGIN\nx\ny\n# END\n");
        assert_eq!(put(&one, "x\ny"), one);
        assert_eq!(put(&one, "z"), "a\n# BEGIN\nz\n# END\n");
        assert_eq!(put(&one, ""), "a\n");
    }

    #[test]
    fn replaces_only_between_two_marks() {
        assert_eq!(
            replace("a1\nb1\n", "1$", "2", None, None).expect("it edits"),
            "a2\nb2\n"
        );
        assert_eq!(
            replace("a1\nb1\nc1\n", "1", "2", Some("a1"), Some("c")).expect("it edits"),
            "a1\nb2\nc1\n"
        );
        assert_eq!(
            replace("a1\n", "1", "2", Some("nope"), None).expect("it edits"),
            "a1\n"
        );
    }

    #[test]
    fn modes_in_every_spelling() {
        assert_eq!(mode("0644", 0, false), Ok(0o644));
        assert_eq!(mode("u=rwx,g=rx,o=", 0o777, false), Ok(0o750));
        assert_eq!(mode("u+x", 0o644, false), Ok(0o744));
        assert_eq!(mode("a+rX", 0o600, false), Ok(0o644));
        assert_eq!(mode("a+rX", 0o700, true), Ok(0o755));
        assert_eq!(mode("go-w", 0o666, false), Ok(0o644));
        assert_eq!(mode("g+s", 0o755, true), Ok(0o2755));
        assert!(mode("+x", 0o644, false).is_err());
    }
}
