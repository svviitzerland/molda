# A web shop on Azure. It is only an example, so nothing here is ever applied.

terraform {
  required_providers {
    azurerm = { source = "hashicorp/azurerm" }
  }
}

provider "azurerm" {
  features {}
}

variable "web_servers" {
  type    = number
  default = 3
}

variable "cache" {
  type    = bool
  default = true
}

variable "ssh_public_key" {
  type    = string
  default = "ssh-rsa <your public key>"
}

resource "azurerm_resource_group" "shop" {
  name     = "shop"
  location = "southeastasia"
}

# ---------- the network ----------

resource "azurerm_virtual_network" "shop" {
  name                = "shop-net"
  resource_group_name = azurerm_resource_group.shop.name
  location            = azurerm_resource_group.shop.location
  address_space       = ["10.10.0.0/16"]
}

resource "azurerm_subnet" "edge" {
  name                 = "edge"
  resource_group_name  = azurerm_resource_group.shop.name
  virtual_network_name = azurerm_virtual_network.shop.name
  address_prefixes     = ["10.10.0.0/24"]
}

resource "azurerm_subnet" "app" {
  name                 = "app"
  resource_group_name  = azurerm_resource_group.shop.name
  virtual_network_name = azurerm_virtual_network.shop.name
  address_prefixes     = ["10.10.1.0/24"]
}

resource "azurerm_subnet" "data" {
  name                 = "data"
  resource_group_name  = azurerm_resource_group.shop.name
  virtual_network_name = azurerm_virtual_network.shop.name
  address_prefixes     = ["10.10.2.0/24"]
}

resource "azurerm_network_security_group" "app" {
  name                = "app"
  resource_group_name = azurerm_resource_group.shop.name
  location            = azurerm_resource_group.shop.location
}

resource "azurerm_subnet_network_security_group_association" "app" {
  subnet_id                 = azurerm_subnet.app.id
  network_security_group_id = azurerm_network_security_group.app.id
}

# ---------- the front ----------

resource "azurerm_public_ip" "edge" {
  name                = "edge"
  resource_group_name = azurerm_resource_group.shop.name
  location            = azurerm_resource_group.shop.location
  allocation_method   = "Static"
}

resource "azurerm_application_gateway" "edge" {
  name                = "edge"
  resource_group_name = azurerm_resource_group.shop.name
  location            = azurerm_resource_group.shop.location

  sku {
    name     = "Standard_v2"
    tier     = "Standard_v2"
    capacity = 2
  }
  gateway_ip_configuration {
    name      = "edge"
    subnet_id = azurerm_subnet.edge.id
  }
  frontend_ip_configuration {
    name                 = "public"
    public_ip_address_id = azurerm_public_ip.edge.id
  }
  frontend_port {
    name = "http"
    port = 80
  }
  backend_address_pool {
    name         = "web"
    ip_addresses = azurerm_network_interface.web[*].private_ip_address
  }
  backend_http_settings {
    name                  = "web"
    port                  = 8080
    protocol              = "Http"
    cookie_based_affinity = "Disabled"
  }
  http_listener {
    name                           = "http"
    frontend_ip_configuration_name = "public"
    frontend_port_name             = "http"
    protocol                       = "Http"
  }
  request_routing_rule {
    name                       = "web"
    rule_type                  = "Basic"
    priority                   = 10
    http_listener_name         = "http"
    backend_address_pool_name  = "web"
    backend_http_settings_name = "web"
  }
}

# ---------- the servers ----------

resource "azurerm_network_interface" "web" {
  count               = var.web_servers
  name                = "web-${count.index + 1}"
  resource_group_name = azurerm_resource_group.shop.name
  location            = azurerm_resource_group.shop.location
  ip_configuration {
    name                          = "main"
    subnet_id                     = azurerm_subnet.app.id
    private_ip_address_allocation = "Dynamic"
  }
}

resource "azurerm_linux_virtual_machine" "web" {
  count                 = var.web_servers
  name                  = "web-${count.index + 1}"
  resource_group_name   = azurerm_resource_group.shop.name
  location              = azurerm_resource_group.shop.location
  size                  = "Standard_B2s"
  zone                  = tostring(count.index % 3 + 1)
  admin_username        = "shop"
  network_interface_ids = [azurerm_network_interface.web[count.index].id]
  admin_ssh_key {
    username   = "shop"
    public_key = var.ssh_public_key
  }
  os_disk {
    caching              = "ReadWrite"
    storage_account_type = "Standard_LRS"
  }
  source_image_reference {
    publisher = "Canonical"
    offer     = "ubuntu-24_04-lts"
    sku       = "server"
    version   = "latest"
  }
}

# ---------- what is kept ----------

resource "azurerm_postgresql_flexible_server" "orders" {
  name                          = "shop-orders"
  resource_group_name           = azurerm_resource_group.shop.name
  location                      = azurerm_resource_group.shop.location
  delegated_subnet_id           = azurerm_subnet.data.id
  private_dns_zone_id           = azurerm_private_dns_zone.data.id
  public_network_access_enabled = false
  sku_name                      = "GP_Standard_D2s_v3"
  version                       = "16"
  zone                          = "1"
}

resource "azurerm_private_dns_zone" "data" {
  name                = "shop.postgres.database.azure.com"
  resource_group_name = azurerm_resource_group.shop.name
}

resource "azurerm_managed_redis" "sessions" {
  count               = var.cache ? 1 : 0
  name                = "shop-sessions"
  resource_group_name = azurerm_resource_group.shop.name
  location            = azurerm_resource_group.shop.location
  sku_name            = "Balanced_B0"
  default_database {}
}

resource "azurerm_storage_account" "assets" {
  name                     = "shopassets"
  resource_group_name      = azurerm_resource_group.shop.name
  location                 = azurerm_resource_group.shop.location
  account_tier             = "Standard"
  account_replication_type = "LRS"
}

resource "azurerm_servicebus_namespace" "orders" {
  name                = "shop-orders"
  resource_group_name = azurerm_resource_group.shop.name
  location            = azurerm_resource_group.shop.location
  sku                 = "Standard"
}

resource "azurerm_log_analytics_workspace" "shop" {
  name                = "shop-logs"
  resource_group_name = azurerm_resource_group.shop.name
  location            = azurerm_resource_group.shop.location
}
