# A small shop on Hetzner with its name at Cloudflare. It is only an example,
# so nothing here is ever applied.

terraform {
  required_providers {
    hcloud     = { source = "hetznercloud/hcloud" }
    cloudflare = { source = "cloudflare/cloudflare" }
  }
}

variable "web_servers" {
  type    = number
  default = 3
}

resource "cloudflare_dns_record" "shop" {
  zone_id = "0123456789abcdef0123456789abcdef"
  name    = "shop.example.com"
  type    = "A"
  ttl     = 1
  proxied = true
  content = hcloud_load_balancer.edge.ipv4
}

resource "hcloud_network" "shop" {
  name     = "shop"
  ip_range = "10.30.0.0/16"
}

resource "hcloud_network_subnet" "app" {
  network_id   = hcloud_network.shop.id
  type         = "cloud"
  network_zone = "ap-southeast"
  ip_range     = "10.30.1.0/24"
}

resource "hcloud_firewall" "web" {
  name = "web"
  rule {
    direction  = "in"
    protocol   = "tcp"
    port       = "22"
    source_ips = ["0.0.0.0/0"]
  }
}

resource "hcloud_load_balancer" "edge" {
  name               = "edge"
  load_balancer_type = "lb11"
  location           = "sin"
}

resource "hcloud_load_balancer_network" "edge" {
  load_balancer_id = hcloud_load_balancer.edge.id
  subnet_id        = hcloud_network_subnet.app.id
}

resource "hcloud_load_balancer_target" "web" {
  count            = var.web_servers
  type             = "server"
  load_balancer_id = hcloud_load_balancer.edge.id
  server_id        = hcloud_server.web[count.index].id
}

resource "hcloud_server" "web" {
  count        = var.web_servers
  name         = "web-${count.index + 1}"
  server_type  = "cpx22"
  image        = "ubuntu-24.04"
  location     = "sin"
  firewall_ids = [hcloud_firewall.web.id]
}

resource "hcloud_server_network" "web" {
  count     = var.web_servers
  server_id = hcloud_server.web[count.index].id
  subnet_id = hcloud_network_subnet.app.id
}

resource "hcloud_server" "database" {
  name        = "database"
  server_type = "cpx32"
  image       = "ubuntu-24.04"
  location    = "sin"
  network {
    subnet_id = hcloud_network_subnet.app.id
  }
}

resource "hcloud_volume" "database" {
  name      = "database"
  size      = 100
  server_id = hcloud_server.database.id
}
