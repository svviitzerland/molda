# Molda

**Shape your infrastructure.**

See it, plan it and change it on one live map. For Terraform and Ansible, written in Rust.

Molda reads the folder you already have. It runs the `tofu` or `terraform` and `ansible` you already use, reads the JSON they print, and draws one map. Your cloud resources and the hosts of your inventory stand on that map together, tied to each other, which is the part no other tool does (yet).

> [!NOTE]
> Molda is new. The reading and the map are done and tested. Running a change is written but has not been tried against a real cloud yet.

## See it without a cloud account

```sh
cargo run -- demo
```

That opens a small estate with a load balancer, two web servers and a database. Press **Plan** and watch what a change would do.

## On your own folder

```sh
molda          # what is there now
molda plan     # what would change, on the map
molda apply    # Terraform first, then Ansible
```

Molda writes no HCL, speaks to no cloud and keeps no account. There is no server and nothing to sign in to. The map comes from `tofu show -json`, `ansible-inventory --list` and `ansible-playbook --check --diff`, read fresh every time.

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

## What it does not do (yet)

Drift, cost, what a playbook left behind on a server, and running Ansible without Ansible. Those are next, not now.

## Secrets

A plan and a state hold passwords in clear text. Molda never puts a value marked sensitive on the map, keeps secret-looking names out of its log, honours `no_log`, and deletes the plan file as soon as it has been used. The interface listens on `127.0.0.1` only, with a key that the first address carries once, and it refuses a request that comes from another page.

## Building it

```sh
cargo build --release
```

Needs Rust 1.85 or newer. `tofu` or `terraform` and `ansible` are only needed for your own folders, never for the example.
