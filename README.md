# Molda

**Shape your infrastructure.**

See it, plan it and change it on one live map. For Terraform and Ansible, written in Rust.

Molda reads the folder you already have. Your cloud resources and the hosts of your inventory stand on one map together, tied to each other, which is the part no other tool does (yet).

For the cloud half it runs the `tofu` or `terraform` you already use and reads the JSON it prints. For the servers it needs nothing installed. Molda reads your playbook and your inventory itself, asks each server over one ssh connection what is already true, and says what would change. When a playbook asks for something Molda does not know (yet), Ansible does all of it if it is installed. Molda never runs half a playbook.

> [!NOTE]
> Molda is new. It has been run next to real Ansible on Ubuntu 24.04, Debian 12 and Amazon Linux 2023, with the nginx, docker, mysql and security roles of geerlingguy, and Molda found nothing left to do after Ansible. The docker and mysql roles do not work on Amazon Linux with Ansible either. Terraform has made real servers on AWS only. For 18 other clouds, Google, Azure, DigitalOcean and Hetzner among them, Molda was tested with what their real providers print, and no server was made there (yet). Try it on a server you can lose first.

## See it without a cloud account

```sh
cargo run -- demo            # aws, azure, google or hetzner
```

That opens a small web shop. Press **Plan** and watch what a change would do. The four examples were made with the real providers and made up answers, and nothing was ever built from them.

## On your own folder

```sh
molda          # what is there now
molda plan     # what would change, on the map
molda apply    # Terraform first, then the servers
```

Molda writes no HCL, speaks to no cloud and keeps no account. There is no server and nothing to sign in to. Everything is read fresh every time.

## Configuring servers

Molda has its own engine. It reads the playbooks and inventories you already have, with `group_vars`, `host_vars`, roles, templates, handlers, loops, conditions, `block` and `rescue`. It knows close to 60 modules for packages, services, files, users, mounts, cron, git, MySQL and more, and it opens Ansible Vault by itself.

The difference is in how it answers. Ansible's check mode asks each module to pretend, and needs Python on the server. Molda asks the server what is actually there with plain `sh`, and works the answer out at home.

- **All or nothing.** If one step can not be done by Molda, the whole playbook goes to Ansible, and the map says why. Without Ansible, nothing runs
- **Checked again first.** Right before the work starts Molda asks every server once more, and stops if something would be removed that nobody agreed to
- **From new server to ready server.** Terraform makes a server, Molda takes its address from Terraform, waits for ssh and configures it in the same run
- **Gone is gone.** A server that is destroyed is left out of the playbook, and Molda tells you to take it out of the inventory

```sh
molda plan --engine molda     # Molda's own engine, and nothing else
molda plan --engine ansible   # the ansible that is installed
molda plan --engine auto      # Molda where it can, Ansible where it cannot
```

### Passwords

A key and a `sudo` that asks for nothing need no extra words. For the rest, Molda takes the options and the variables Ansible has.

```sh
molda apply --ask-pass --ask-become-pass
molda apply --ask-vault-pass
molda apply --vault-password-file <your file>
```

A password never stands in a command, in a file on the server or in the log. A wrong one for `sudo` is tried once and not again, so no account gets locked.

To draw saved JSON instead of running anything, which is what a CI job wants:

```sh
molda read --plan plan.json --inventory inventory.json
```

## What it does

- **The layers you know.** Cloud, region, network, zone and subnet lie on top of each other, with everything standing where your files put it. In 3D, or flat like the diagrams of AWS
- **The official icons.** AWS, Azure and Google Cloud have their own. Every other provider gets a plain drawing, with the logo of its maker where there is one
- **One map.** Cloud resources, the servers under them and the hosts that configure them, in one picture
- **Changes on that map.** New, changed, made again and destroyed, each in its own colour, with the lines that would carry traffic
- **Hosts tied to servers.** Matched on address first, then on name, and the map says which rule found each pair
- **Nothing hidden.** A host your inventory has and Terraform does not stands apart instead of disappearing
- **An honest check.** A `shell` or `command` task says "not known before it runs", never "no change"
- **A separate yes for every loss.** A server, a package or a file that would go needs its own yes, by name, before Run opens
- **No Python on the server.** One ssh connection and plain `sh`, with nothing installed at the other end

## What it does not do (yet)

Drift, cost, Windows, dumps and free queries in MySQL, and the long tail of Ansible modules. For those modules, keep Ansible installed and Molda will hand the playbook over.

## Secrets

A plan and a state hold passwords in clear text. Molda never puts a value marked sensitive on the map, keeps secret-looking names out of its log, honours `no_log`, hides whatever came out of a vault, and deletes the plan file as soon as it has been used. The interface listens on `127.0.0.1` only, with a key that the first address carries once, and it refuses a request that comes from another page.

## Building it

```sh
cargo build --release
```

Needs Rust 1.85 or newer. `tofu` or `terraform` is only needed for your own cloud folders, never for the example, and Ansible is never needed at all.

The interface is written in Svelte and comes built in `ui/dist`, so Node is only needed to change it.

```sh
cd ui && npm ci && npm run build
```

The icons belong to their makers and are not under the license of Molda. See [ui/public/icons](ui/public/icons/README.md).
