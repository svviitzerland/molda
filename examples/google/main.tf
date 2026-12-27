# A web shop on Google Cloud. It is only an example, so nothing here is ever
# applied.

terraform {
  required_providers {
    google = { source = "hashicorp/google" }
  }
}

provider "google" {
  project = "shop-example"
  region  = "asia-southeast2"
}

variable "worker" {
  type    = bool
  default = true
}

variable "nodes" {
  type    = number
  default = 3
}

# ---------- the network ----------

resource "google_compute_network" "shop" {
  name                    = "shop"
  auto_create_subnetworks = false
}

resource "google_compute_subnetwork" "app" {
  name          = "app"
  network       = google_compute_network.shop.id
  region        = "asia-southeast2"
  ip_cidr_range = "10.20.0.0/20"
}

resource "google_compute_subnetwork" "jobs" {
  name          = "jobs"
  network       = google_compute_network.shop.id
  region        = "asia-southeast2"
  ip_cidr_range = "10.20.16.0/20"
}

resource "google_compute_router" "shop" {
  name    = "shop"
  network = google_compute_network.shop.id
  region  = "asia-southeast2"
}

resource "google_compute_router_nat" "out" {
  name                               = "out"
  router                             = google_compute_router.shop.name
  region                             = "asia-southeast2"
  nat_ip_allocate_option             = "AUTO_ONLY"
  source_subnetwork_ip_ranges_to_nat = "ALL_SUBNETWORKS_ALL_IP_RANGES"
}

resource "google_compute_firewall" "health" {
  name          = "health"
  network       = google_compute_network.shop.name
  source_ranges = ["35.191.0.0/16"]
  allow {
    protocol = "tcp"
    ports    = ["8080"]
  }
}

# ---------- the front ----------

resource "google_dns_managed_zone" "shop" {
  name     = "shop"
  dns_name = "shop.example.com."
}

resource "google_dns_record_set" "shop" {
  managed_zone = google_dns_managed_zone.shop.name
  name         = "shop.example.com."
  type         = "A"
  ttl          = 300
  rrdatas      = [google_compute_global_forwarding_rule.edge.ip_address]
}

resource "google_compute_global_forwarding_rule" "edge" {
  name       = "edge"
  target     = google_compute_target_http_proxy.edge.id
  port_range = "80"
}

resource "google_compute_target_http_proxy" "edge" {
  name    = "edge"
  url_map = google_compute_url_map.edge.id
}

resource "google_compute_url_map" "edge" {
  name            = "edge"
  default_service = google_compute_backend_service.web.id
}

resource "google_compute_backend_service" "web" {
  name = "web"
  backend {
    group = google_compute_instance_group.web.id
  }
}

# ---------- what runs ----------

resource "google_compute_instance_group" "web" {
  name      = "web"
  zone      = "asia-southeast2-a"
  instances = google_compute_instance.web[*].self_link
}

resource "google_compute_instance" "web" {
  count        = 2
  name         = "web-${count.index + 1}"
  zone         = "asia-southeast2-a"
  machine_type = "e2-medium"
  boot_disk {
    initialize_params {
      image = "debian-cloud/debian-12"
    }
  }
  network_interface {
    subnetwork = google_compute_subnetwork.app.id
  }
}

resource "google_container_cluster" "jobs" {
  name                     = "jobs"
  location                 = "asia-southeast2"
  network                  = google_compute_network.shop.id
  subnetwork               = google_compute_subnetwork.jobs.id
  initial_node_count       = 1
  remove_default_node_pool = true
}

resource "google_container_node_pool" "jobs" {
  name       = "jobs"
  cluster    = google_container_cluster.jobs.id
  node_count = var.nodes
}

resource "google_cloud_run_v2_service" "mailer" {
  count    = var.worker ? 1 : 0
  name     = "mailer"
  location = "asia-southeast2"
  template {
    containers {
      image = "asia-southeast2-docker.pkg.dev/shop-example/shop/mailer"
      env {
        name  = "DATABASE"
        value = google_sql_database_instance.orders.connection_name
      }
    }
  }
}

resource "google_pubsub_topic" "orders" {
  name = "orders"
}

resource "google_pubsub_subscription" "mailer" {
  count = var.worker ? 1 : 0
  name  = "mailer"
  topic = google_pubsub_topic.orders.id
  push_config {
    push_endpoint = google_cloud_run_v2_service.mailer[0].uri
  }
}

# ---------- what is kept ----------

resource "google_sql_database_instance" "orders" {
  name             = "orders"
  region           = "asia-southeast2"
  database_version = "POSTGRES_16"
  settings {
    tier = "db-custom-2-7680"
    ip_configuration {
      ipv4_enabled    = false
      private_network = google_compute_network.shop.id
    }
  }
}

resource "google_redis_instance" "sessions" {
  name               = "sessions"
  region             = "asia-southeast2"
  memory_size_gb     = 1
  authorized_network = google_compute_network.shop.id
}

resource "google_storage_bucket" "assets" {
  name     = "shop-assets-example"
  location = "ASIA-SOUTHEAST2"
}
