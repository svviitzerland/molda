//! What a server is. Asked in one go, before anything else is asked.

use super::jinja::PARTIAL;
use serde_json::{Map, Value, json};

/// The part of it Molda itself needs to know.
#[derive(Clone, Debug, Default)]
pub struct Facts {
    /// `apt`, `dnf`, `yum`, `apk`, `pacman` or `zypper`, or nothing known.
    pub packager: String,
    /// `systemd` or `openrc`, or nothing known.
    pub services: String,
    /// GNU `stat` takes `-c`, the BSD one takes `-f`.
    pub gnu: bool,
    /// Everything a playbook may ask for, without the `ansible_` in front.
    pub known: Map<String, Value>,
}

pub const ASK: &str = r#"
say() { printf '%s=%s\n' "$1" "$2"; }
say kernel_name "$(uname -s)"
say kernel "$(uname -r)"
say machine "$(uname -m)"
say nodename "$(uname -n)"
say fqdn "$(hostname -f 2>/dev/null || uname -n)"
for p in apt-get dnf yum apk pacman zypper; do
  if command -v $p >/dev/null 2>&1; then say packager $p; break; fi
done
if [ -d /run/systemd/system ]; then say services systemd
elif command -v rc-service >/dev/null 2>&1; then say services openrc; fi
stat -c '%a' / >/dev/null 2>&1 && say stat gnu
if [ -r /etc/os-release ]; then
  while IFS= read -r line; do say "os.${line%%=*}" "${line#*=}"; done < /etc/os-release
fi
[ -r /etc/debian_version ] && say debian_version "$(cat /etc/debian_version)"
[ -r /etc/redhat-release ] && say redhat_release "$(cat /etc/redhat-release)"
command -v sw_vers >/dev/null 2>&1 && say mac_version "$(sw_vers -productVersion)"
say cpus "$(getconf _NPROCESSORS_ONLN 2>/dev/null)"
[ -r /proc/cpuinfo ] && grep -E '^(processor|physical id|core id|cpu cores|siblings|vendor_id|model name)' /proc/cpuinfo | sed 's/[[:space:]]*:[[:space:]]*/|/; s/^/cpu=/'
[ -r /proc/meminfo ] && while read -r key n rest; do
  case $key in MemTotal:|MemFree:|SwapTotal:|SwapFree:) say "mem.${key%:}" "$n";; esac
done < /proc/meminfo
if command -v ip >/dev/null 2>&1; then
  say route "$(ip -4 route get 1.1.1.1 2>/dev/null | head -n 1)"
  ip -4 -o addr show 2>/dev/null | while read -r n dev fam cidr rest; do say addr4 "$dev $cidr"; done
  ip -6 -o addr show scope global 2>/dev/null | while read -r n dev fam cidr rest; do say addr6 "$dev $cidr"; done
fi
if [ -r /proc/mounts ]; then
  slow=; command -v timeout >/dev/null 2>&1 && slow='timeout 5'
  while read -r dev at kind opts dump pass; do
    case $dev in /*|*:/*) ;; *) continue;; esac
    say mount "$dev $at $kind $opts $dump $pass $($slow stat -f -c '%S %b %a %s %c %d' "$(printf '%b' "$at")" 2>/dev/null)"
  done < /proc/mounts
  while read -r id up dev root at rest; do [ "$root" = / ] || say bind "$at"; done < /proc/self/mountinfo
  ! command -v udevadm >/dev/null 2>&1 || say uuid "/dev/root $(udevadm info --query property --name /dev/root 2>/dev/null | sed -n 's/^ID_FS_UUID=//p')"
  command -v lsblk >/dev/null 2>&1 && lsblk -lnpo NAME,UUID 2>/dev/null | while read -r dev id; do [ -n "$id" ] && say uuid "$dev $id"; done
fi
say user_id "$(id -un)"
say user_uid "$(id -u)"
say user_gid "$(id -g)"
say user_dir "$HOME"
say user_shell "$SHELL"
command -v getenforce >/dev/null 2>&1 && say selinux "$(getenforce)"
command -v python3 >/dev/null 2>&1 && say python "$(python3 -c 'import platform; print(platform.python_version())' 2>/dev/null)"
case $(cat /proc/1/cgroup 2>/dev/null) in */docker*) say box docker;; */lxc/*|*/machine.slice/machine-lxc*) say box lxc;; *containerd.service*) say box containerd;; esac
[ -r /proc/1/environ ] && say box "$(tr '\0' '\n' < /proc/1/environ 2>/dev/null | sed -n 's/^container=//p')"
[ -r /run/systemd/container ] && say box "$(cat /run/systemd/container)"
[ -e /.dockerenv ] && say box docker
[ -e /proc/xen ] && case $(cat /proc/xen/capabilities 2>/dev/null) in *control_d*) say xen host;; *) say xen guest;; esac
for p in product_name sys_vendor bios_vendor; do [ -r /sys/devices/virtual/dmi/id/$p ] && say "dmi.$p" "$(cat /sys/devices/virtual/dmi/id/$p)"; done
[ -r /proc/modules ] && while read -r m rest; do case $m in kvm|vboxdrv|virtio) say module $m;; esac; done < /proc/modules
[ -e /dev/kvm ] && say module kvm
say date "$(date '+%Y|%m|%d|%H|%M|%S|%s|%Z')"
env | while IFS= read -r line; do case $line in *=*) say "env.${line%%=*}" "${line#*=}";; esac; done
exit 0
"#;

/// The name Ansible gives a system, and the family it puts it in.
fn system(id: &str) -> Option<(&'static str, &'static str)> {
    Some(match id {
        "ubuntu" => ("Ubuntu", "Debian"),
        "debian" => ("Debian", "Debian"),
        "raspbian" => ("Debian", "Debian"),
        "linuxmint" => ("Linux Mint", "Debian"),
        "pop" => ("Pop!_OS", "Debian"),
        "kali" => ("Kali", "Debian"),
        "centos" => ("CentOS", "RedHat"),
        "rhel" => ("RedHat", "RedHat"),
        "rocky" => ("Rocky", "RedHat"),
        "almalinux" => ("AlmaLinux", "RedHat"),
        "fedora" => ("Fedora", "RedHat"),
        "amzn" => ("Amazon", "RedHat"),
        "ol" => ("OracleLinux", "RedHat"),
        "alpine" => ("Alpine", "Alpine"),
        "arch" => ("Archlinux", "Archlinux"),
        "opensuse-leap" => ("openSUSE Leap", "Suse"),
        "opensuse-tumbleweed" => ("openSUSE Tumbleweed", "Suse"),
        "sles" => ("SLES", "Suse"),
        _ => return None,
    })
}

type Counts<'a> = Vec<(&'a str, u64)>;

/// What kind of machine this is, a real one or one inside another.
fn virtual_kind(pairs: &[(&str, &str)]) -> (&'static str, &'static str) {
    let get = |key: &str| {
        pairs
            .iter()
            .find(|(k, v)| *k == key && !v.is_empty())
            .map_or("", |(_, v)| *v)
    };
    let module = |name: &str| pairs.contains(&("module", name));
    match get("box") {
        "" => {}
        "docker" => return ("docker", "guest"),
        "lxc" => return ("lxc", "guest"),
        "podman" => return ("podman", "guest"),
        "containerd" => return ("containerd", "guest"),
        "systemd-nspawn" => return ("systemd-nspawn", "guest"),
        _ => return ("container", "guest"),
    }
    match get("xen") {
        "host" => return ("xen", "host"),
        "guest" => return ("xen", "guest"),
        _ => {}
    }
    let (product, vendor, bios) = (
        get("dmi.product_name"),
        get("dmi.sys_vendor"),
        get("dmi.bios_vendor"),
    );
    let inside = match (product, vendor, bios) {
        ("KVM" | "KVM Server" | "Bochs" | "AHV" | "CloudStack KVM Hypervisor", ..) => "kvm",
        (_, "oVirt", _) => "oVirt",
        ("OpenStack Compute" | "OpenStack Nova", ..) => "openstack",
        ("BHYVE", ..) => "bhyve",
        (p, ..) if p.starts_with("VMware") => "VMware",
        (_, _, "Xen") => "xen",
        (_, _, "innotek GmbH") => "virtualbox",
        (_, _, "Amazon EC2" | "DigitalOcean" | "Hetzner" | "Linode") => "kvm",
        (_, "QEMU" | "Amazon EC2" | "DigitalOcean" | "Google" | "Scaleway" | "Nutanix", _) => "kvm",
        (_, "KubeVirt", _) => "KubeVirt",
        (_, "Microsoft Corporation", _) => "VirtualPC",
        (_, "Parallels Software International Inc.", _) => "parallels",
        (_, "OpenStack Foundation", _) => "openstack",
        _ => "",
    };
    match inside {
        "" if module("kvm") => ("kvm", "host"),
        "" if module("vboxdrv") => ("virtualbox", "host"),
        "" if module("virtio") => ("kvm", "guest"),
        "" => ("NA", "NA"),
        inside => (inside, "guest"),
    }
}

/// What is mounted, with how much room is left.
fn mounts(pairs: &[(&str, &str)]) -> Value {
    let all = |key: &'static str| {
        pairs
            .iter()
            .filter(move |(k, _)| *k == key)
            .map(|(_, v)| *v)
    };
    let clean = |t: &str| {
        t.replace("\\040", " ")
            .replace("\\011", "\t")
            .replace("\\134", "\\")
    };
    let mut out: Vec<Value> = Vec::new();
    for line in all("mount") {
        let f: Vec<&str> = line.split_whitespace().collect();
        if f.len() < 6 || f[2] == "none" {
            continue;
        }
        let number = |n: usize| f.get(n).and_then(|t| t.parse::<u64>().ok()).unwrap_or(0);
        let mut options = f[3].to_string();
        if all("bind").any(|b| b == f[1]) {
            options.push_str(",bind");
        }
        let id = all("uuid")
            .find_map(|l| {
                l.strip_prefix(f[0])?
                    .strip_prefix(' ')
                    .filter(|i| !i.is_empty())
            })
            .unwrap_or("N/A");
        let mut one = json!({
            "mount": clean(f[1]), "device": clean(f[0]), "fstype": f[2], "options": options,
            "dump": number(4), "passno": number(5), "uuid": id,
        });
        if f.len() == 12 {
            let (size, total, free) = (number(6), number(7), number(8));
            for (key, n) in [
                ("size_total", size * total),
                ("size_available", size * free),
                ("block_size", number(9)),
                ("block_total", total),
                ("block_available", free),
                ("block_used", total.saturating_sub(free)),
                ("inode_total", number(10)),
                ("inode_available", number(11)),
                ("inode_used", number(10).saturating_sub(number(11))),
            ] {
                one[key] = json!(n);
            }
        }
        // The last one on a path is the one that shows.
        out.retain(|m| m["mount"] != one["mount"]);
        out.push(one);
    }
    Value::Array(out)
}

/// How many processors there are, counted the way Ansible counts them, with
/// its odd corners, because roles do sums with these.
fn processors(pairs: &[(&str, &str)], machine: &str) -> Vec<(&'static str, u64)> {
    let lines: Vec<(&str, &str)> = pairs
        .iter()
        .filter(|(k, _)| *k == "cpu")
        .filter_map(|(_, v)| v.split_once('|'))
        .collect();
    if lines.is_empty() {
        return Vec::new();
    }
    let count = |key: &str| lines.iter().filter(|(k, _)| *k == key).count() as u64;
    let (mut sockets, mut cores): (Counts<'_>, Counts<'_>) = (Vec::new(), Vec::new());
    let (mut socket, mut core) = ("0", "0");
    let set = |list: &mut Vec<(&str, u64)>, at: usize, n: u64| list[at].1 = n;
    for (key, value) in &lines {
        let n = || value.parse().unwrap_or(1);
        match *key {
            "physical id" => {
                socket = value;
                if !sockets.iter().any(|(s, _)| s == value) {
                    sockets.push((value, 1));
                }
            }
            "core id" => {
                core = value;
                if !sockets.iter().any(|(s, _)| s == value) {
                    match cores.iter().position(|(c, _)| c == value) {
                        Some(at) => set(&mut cores, at, 1),
                        None => cores.push((value, 1)),
                    }
                }
            }
            "cpu cores" => match sockets.iter().position(|(s, _)| *s == socket) {
                Some(at) => set(&mut sockets, at, n()),
                None => sockets.push((socket, n())),
            },
            "siblings" => match cores.iter().position(|(c, _)| *c == core) {
                Some(at) => set(&mut cores, at, n()),
                None => cores.push((core, n())),
            },
            _ => {}
        }
    }
    let mut all = count("processor") + count("vendor_id") + count("model name");
    if count("vendor_id") > 0 && count("vendor_id") == count("model name") {
        all = count("vendor_id");
    }
    if ["armv", "aarch", "ppc"]
        .iter()
        .any(|a| machine.starts_with(a))
    {
        all = count("processor");
    }
    let sockets_n = if sockets.is_empty() {
        all
    } else {
        sockets.len() as u64
    };
    let each = sockets.first().map_or(1, |(_, n)| *n).max(1);
    // Python rounds a half to the even side.
    let threads =
        (cores.first().map_or(1, |(_, n)| *n) as f64 / each as f64).round_ties_even() as u64;
    vec![
        ("processor_count", sockets_n),
        ("processor_cores", each),
        ("processor_threads_per_core", threads),
        ("processor_vcpus", threads * sockets_n * each),
    ]
}

fn mask(bits: u32) -> String {
    let m = if bits == 0 {
        0
    } else {
        u32::MAX << (32 - bits.min(32))
    };
    std::net::Ipv4Addr::from(m).to_string()
}

impl Facts {
    pub fn read(said: &str) -> Facts {
        let pairs: Vec<(&str, &str)> = said.lines().filter_map(|l| l.split_once('=')).collect();
        let get = |key: &str| {
            pairs
                .iter()
                .find(|(k, v)| *k == key && !v.is_empty())
                .map(|(_, v)| *v)
        };
        let mut known = Map::new();
        let mut put = |key: &str, value: Value| {
            known.insert(key.to_string(), value);
        };

        let mac = get("kernel_name") == Some("Darwin");
        put("system", json!(get("kernel_name").unwrap_or("")));
        put("kernel", json!(get("kernel").unwrap_or("")));
        let machine = get("machine").unwrap_or("");
        put("machine", json!(machine));
        put("architecture", json!(machine));
        put(
            "userspace_bits",
            json!(if machine.contains("64") { "64" } else { "32" }),
        );
        let node = get("nodename").unwrap_or("");
        put("nodename", json!(node));
        put("hostname", json!(node.split('.').next().unwrap_or("")));
        let fqdn = get("fqdn").unwrap_or(node);
        put("fqdn", json!(fqdn));
        put("domain", json!(fqdn.split_once('.').map_or("", |(_, d)| d)));

        let packager = match get("packager").unwrap_or("") {
            "apt-get" => "apt",
            other => other,
        };
        if !packager.is_empty() {
            put("pkg_mgr", json!(packager));
        }
        let services = get("services").unwrap_or("");
        if !services.is_empty() {
            put("service_mgr", json!(services));
        } else if mac {
            put("service_mgr", json!("launchd"));
        }

        let os =
            |key: &str| get(&format!("os.{key}")).map(|v| v.trim_matches(['"', '\'']).to_string());
        if mac {
            put("distribution", json!("MacOSX"));
            put("os_family", json!("Darwin"));
            if let Some(v) = get("mac_version") {
                put("distribution_version", json!(v));
                put(
                    "distribution_major_version",
                    json!(v.split('.').next().unwrap_or("")),
                );
            }
        } else if let Some((name, family)) = os("ID").as_deref().and_then(system) {
            put("distribution", json!(name));
            put("os_family", json!(family));
            let mut version = os("VERSION_ID").unwrap_or_default();
            // Debian leaves the small number out, and Ansible puts it back.
            if name == "Debian" {
                if let Some(v) =
                    get("debian_version").filter(|v| v.starts_with(|c: char| c.is_ascii_digit()))
                {
                    version = v.to_string();
                }
            }
            // `9.4` is what the release file of the RedHat family says.
            if let Some(v) = get("redhat_release")
                .filter(|_| family == "RedHat")
                .and_then(|v| {
                    v.split_whitespace()
                        .find(|w| w.starts_with(|c: char| c.is_ascii_digit()))
                })
            {
                version = v.to_string();
            }
            if !version.is_empty() {
                put(
                    "distribution_major_version",
                    json!(version.split('.').next().unwrap_or("")),
                );
                put("distribution_version", json!(version));
            }
            if let Some(code) = os("VERSION_CODENAME") {
                put("distribution_release", json!(code));
            }
        }

        for (key, n) in processors(&pairs, machine) {
            put(key, json!(n));
        }
        if let Some(n) = get("cpus").and_then(|n| n.parse::<u64>().ok()) {
            put("processor_nproc", json!(n));
        }
        let mem = |key: &str| {
            get(&format!("mem.{key}"))
                .and_then(|n| n.parse::<u64>().ok())
                .map(|kb| kb / 1024)
        };
        for (key, from) in [
            ("memtotal_mb", "MemTotal"),
            ("memfree_mb", "MemFree"),
            ("swaptotal_mb", "SwapTotal"),
            ("swapfree_mb", "SwapFree"),
        ] {
            if let Some(n) = mem(from) {
                put(key, json!(n));
            }
        }

        let addresses = |key: &str| -> Vec<(String, String, u32)> {
            pairs
                .iter()
                .filter(|(k, _)| *k == key)
                .filter_map(|(_, v)| {
                    let (dev, cidr) = v.split_once(' ')?;
                    let (ip, bits) = cidr.split_once('/').unwrap_or((cidr, "32"));
                    let dev = dev.split('@').next().unwrap_or(dev);
                    Some((dev.to_string(), ip.to_string(), bits.parse().unwrap_or(32)))
                })
                .collect()
        };
        let four = addresses("addr4");
        let route: Vec<&str> = get("route").unwrap_or("").split_whitespace().collect();
        let after = |word: &str| {
            route
                .iter()
                .position(|w| *w == word)
                .and_then(|i| route.get(i + 1))
                .copied()
        };
        if !four.is_empty() {
            let mut names: Vec<&String> = four.iter().map(|(d, ..)| d).collect();
            names.dedup();
            put("interfaces", json!(names));
            put(
                "all_ipv4_addresses",
                json!(
                    four.iter()
                        .filter(|(d, ..)| d != "lo")
                        .map(|(_, ip, _)| ip)
                        .collect::<Vec<_>>()
                ),
            );
            put(
                "all_ipv6_addresses",
                json!(
                    addresses("addr6")
                        .iter()
                        .map(|(_, ip, _)| ip)
                        .collect::<Vec<_>>()
                ),
            );
            for (dev, ip, bits) in &four {
                let mut about = Map::new();
                about.insert("device".into(), json!(dev));
                about.insert("ipv4".into(), json!({"address": ip, "netmask": mask(*bits), "prefix": bits.to_string(), PARTIAL: true}));
                about.insert(PARTIAL.into(), json!(true));
                put(&dev.replace(['-', '.'], "_"), Value::Object(about));
            }
        }
        if let (Some(ip), Some(dev)) = (after("src"), after("dev")) {
            let bits = four
                .iter()
                .find(|(_, a, _)| a == ip)
                .map_or(32, |(.., b)| *b);
            put(
                "default_ipv4",
                json!({"address": ip, "interface": dev, "gateway": after("via"), "netmask": mask(bits),
                       "prefix": bits.to_string(), PARTIAL: true}),
            );
        }

        for key in ["user_id", "user_dir", "user_shell"] {
            if let Some(v) = get(key) {
                put(key, json!(v));
            }
        }
        for key in ["user_uid", "user_gid"] {
            if let Some(n) = get(key).and_then(|v| v.parse::<u64>().ok()) {
                put(key, json!(n));
            }
        }
        if !mac && !said.is_empty() {
            put(
                "selinux",
                match get("selinux") {
                    None | Some("Disabled") => json!({"status": "disabled", PARTIAL: true}),
                    Some(mode) => {
                        json!({"status": "enabled", "mode": mode.to_lowercase(), PARTIAL: true})
                    }
                },
            );
        }
        if let Some(v) = get("python") {
            put("python_version", json!(v));
        }
        if let Some(date) = get("date") {
            let p: Vec<&str> = date.split('|').collect();
            if let [year, month, day, hour, minute, second, epoch, tz] = p[..] {
                put(
                    "date_time",
                    json!({"year": year, "month": month, "day": day, "hour": hour, "minute": minute, "second": second,
                           "epoch": epoch, "tz": tz, "date": format!("{year}-{month}-{day}"),
                           "time": format!("{hour}:{minute}:{second}"), PARTIAL: true}),
                );
            }
        }
        let env: Map<String, Value> = pairs
            .iter()
            .filter_map(|(k, v)| Some((k.strip_prefix("env.")?.to_string(), json!(v))))
            .collect();
        put("env", Value::Object(env));
        if get("kernel_name") == Some("Linux") {
            put("mounts", mounts(&pairs));
            let (kind, role) = virtual_kind(&pairs);
            put("virtualization_type", json!(kind));
            put("virtualization_role", json!(role));
        }
        put("local", json!({}));

        Facts {
            packager: packager.to_string(),
            services: services.to_string(),
            gnu: get("stat").is_some(),
            known,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn says_what_ansible_would_say() {
        let facts = Facts::read(
            "kernel_name=Linux\nkernel=6.8.0\nmachine=aarch64\nnodename=web-1.x.net\nfqdn=web-1.x.net\npackager=apt-get\nservices=systemd\nstat=gnu\nos.ID=debian\nos.VERSION_ID=\"12\"\nos.VERSION_CODENAME=bookworm\ndebian_version=12.7\ncpus=2\nmem.MemTotal:=1\nmem.MemTotal=2097152\nroute=1.1.1.1 via 10.0.1.1 dev ens5 src 10.0.1.11 uid 0\naddr4=lo 127.0.0.1/8\naddr4=ens5 10.0.1.11/20\nenv.PATH=/bin:/usr/bin\n",
        );
        let k = &facts.known;
        assert_eq!(k["distribution"], "Debian");
        assert_eq!(k["os_family"], "Debian");
        assert_eq!(k["distribution_version"], "12.7");
        assert_eq!(k["distribution_major_version"], "12");
        assert_eq!(k["distribution_release"], "bookworm");
        assert_eq!(k["hostname"], "web-1");
        assert_eq!(k["domain"], "x.net");
        assert_eq!(k["memtotal_mb"], 2048);
        assert_eq!(k["default_ipv4"]["address"], "10.0.1.11");
        assert_eq!(k["default_ipv4"]["netmask"], "255.255.240.0");
        assert_eq!(k["all_ipv4_addresses"], json!(["10.0.1.11"]));
        assert_eq!(k["env"]["PATH"], "/bin:/usr/bin");
        assert_eq!(facts.packager, "apt");
    }

    #[test]
    fn counts_processors_the_way_ansible_does() {
        let get = |said: &str| {
            let k = Facts::read(said).known;
            [
                "processor_count",
                "processor_cores",
                "processor_threads_per_core",
                "processor_vcpus",
            ]
            .map(|n| k[n].as_u64().unwrap_or(99))
        };
        assert_eq!(
            get("machine=aarch64\ncpu=processor|0\ncpu=processor|1\n"),
            [2, 1, 1, 2]
        );
        let x86 = |n: u8, core: u8| {
            format!(
                "cpu=processor|{n}\ncpu=vendor_id|x\ncpu=model name|y\ncpu=physical id|0\ncpu=siblings|4\ncpu=core id|{core}\ncpu=cpu cores|2\n"
            )
        };
        let said = format!(
            "machine=x86_64\n{}{}{}{}",
            x86(0, 0),
            x86(1, 1),
            x86(2, 0),
            x86(3, 1)
        );
        assert_eq!(get(&said), [1, 2, 2, 4]);
    }

    #[test]
    fn a_system_it_does_not_know_is_left_out() {
        let facts = Facts::read("kernel_name=Linux\nos.ID=mystery\n");
        assert!(!facts.known.contains_key("os_family"));
    }
}
