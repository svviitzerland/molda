# Molda

**Shape your infrastructure.**

See it, plan it and change it on one live map. For Terraform and Ansible, written in Rust.

Molda reads the folder you already have. Your cloud resources and the hosts of your inventory stand on one map together, tied to each other, which is the part no other tool does (yet).

For the cloud half it runs the `tofu` or `terraform` you already use and reads the JSON it prints. For the servers it needs nothing installed. Molda reads your playbook and your inventory itself, asks each server over one ssh connection what is already true, and says what would change. Ansible is still there if you want it, and Molda falls back to it for a playbook it cannot read.

> [!NOTE]
> Molda is new. Reading, the map and configuring servers are done and tested, over ssh against a real Debian box. Running a Terraform change is written but has not been tried against a real cloud yet.

## See it without a cloud account

```sh
cargo run -- demo
```

That opens a small estate with a load balancer, two web servers and a database. Press **Plan** and watch what a change would do.

## On your own folder

```sh
molda          # what is there now
molda plan     # what would change, on the map
molda apply    # Terraform first, then the servers
```

Molda writes no HCL, speaks to no cloud and keeps no account. There is no server and nothing to sign in to. Everything is read fresh every time.

## Configuring servers

Molda has its own engine. It reads the playbooks and inventories you already have, in YAML or the INI kind, with `group_vars`, `host_vars` and roles. It knows `apt`, `dnf`, `yum`, `apk`, `pacman`, `zypper`, `package`, `service`, `systemd`, `file`, `copy`, `lineinfile`, `command` and `shell`.

The difference is in how it answers. Ansible's check mode asks each module to pretend, one round trip per task. Molda asks the server what is actually there, every question for that host in a single round trip, and works the answer out at home. A plan for five tasks over ssh takes about a tenth of a second.

Nothing is guessed. A `when` it cannot work out, a `{{ value | filter }}`, a template, a module it does not know, a host with no package manager it recognises: each one says so on the map, and is left alone when the work runs. A task that takes a package or a file away needs its own yes, like a server that would be destroyed.

```sh
molda plan --engine molda     # Molda's own engine, and nothing else
molda plan --engine ansible   # the ansible that is installed
molda plan --engine auto      # Molda where it can, Ansible where it cannot
```

To draw saved JSON instead of running anything, which is what a CI job wants:

```sh
molda read --plan plan.json --inventory inventory.json
```

## What it does

- **One map.** Cloud resources, the servers under them and the hosts that configure them, in one picture
- **Changes on that map.** New, changed, made again and destroyed, each in its own colour, with the lines that would carry traffic
- **Hosts tied to servers.** Matched on address first, then on name, and the map says which rule found each pair
- **Nothing hidden.** A host your inventory has and Terraform does not stands apart instead of disappearing
- **An honest check.** A `shell` or `command` task says "not known before it runs", never "no change"
- **A separate yes for every destroy.** The Run button stays locked until each one is agreed, one at a time
- **No Python on the server.** One ssh connection, one round trip of plain `sh`, nothing installed at the other end

## What it does not do (yet)

Drift, cost, Jinja templates, handlers, `block`, and the long tail of Ansible modules. For those, keep Ansible installed and Molda will hand the playbook over.

## Secrets

A plan and a state hold passwords in clear text. Molda never puts a value marked sensitive on the map, keeps secret-looking names out of its log, honours `no_log`, and deletes the plan file as soon as it has been used. The interface listens on `127.0.0.1` only, with a key that the first address carries once, and it refuses a request that comes from another page.

## Building it

```sh
cargo build --release
```

Needs Rust 1.85 or newer. `tofu` or `terraform` is only needed for your own cloud folders, never for the example, and Ansible is never needed at all.
