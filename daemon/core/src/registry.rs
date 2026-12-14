//! The resource registry, ported one-to-one from `unifi_api.py`. One table
//! drives the whole UI: the Volt page renders a grid per entry, the API
//! controller maps verbs onto these paths, and `resources` publishes it to
//! the frontend.

use std::collections::BTreeMap;
use std::sync::LazyLock;

use serde_json::{json, Value};

#[derive(Debug, Clone)]
pub struct Column {
    pub key: &'static str,
    pub label: &'static str,
    pub kind: &'static str,
}

const fn col(key: &'static str, label: &'static str) -> Column {
    Column { key, label, kind: "text" }
}
const fn colk(key: &'static str, label: &'static str, kind: &'static str) -> Column {
    Column { key, label, kind }
}

#[derive(Debug, Clone)]
pub struct Resource {
    pub label: &'static str,
    /// Classic-API path with `{site}` placeholder.
    pub path: &'static str,
    /// Integration-API path (api-key mode); None means classic-only.
    pub api_key_path: Option<&'static str>,
    pub readonly: bool,
    pub columns: Vec<Column>,
    pub fields: Vec<&'static str>,
    /// Report endpoints: append `?start=&end=` over this many hours.
    pub timespan_hours: Option<i64>,
    /// v2 paths (session mode only, mirrors the classic root).
    pub v2: bool,
    /// Some listings are POSTs with a fixed payload.
    pub list_method: Option<&'static str>,
    pub list_payload: Option<Value>,
    /// Settings sections: filter `get/setting` entries on `key`.
    pub settings_key: Option<&'static str>,
    /// Explicit write path (settings sections and singletons).
    pub set_path: Option<&'static str>,
    /// Singleton objects match on `_id`/`name` and cannot be deleted.
    pub singleton: bool,
}

impl Resource {
    /// Serialisable view for the frontend and the MCP registry.
    pub fn to_json(&self) -> Value {
        json!({
            "label": self.label,
            "columns": self.columns.iter().map(|c| json!({
                "key": c.key, "label": c.label, "type": c.kind,
            })).collect::<Vec<_>>(),
            "fields": self.fields,
            "readonly": self.readonly,
            "singleton": self.singleton,
        })
    }
}

/// Defaults for every registry entry; entries override with struct-update
/// syntax (`Resource { readonly: true, ..base("Sites", "self/sites") }`).
const fn base(label: &'static str, path: &'static str) -> Resource {
    Resource {
        label,
        path,
        api_key_path: None,
        readonly: false,
        columns: vec![],
        fields: vec![],
        timespan_hours: None,
        v2: false,
        list_method: None,
        list_payload: None,
        settings_key: None,
        set_path: None,
        singleton: false,
    }
}

/// Insertion order of the Python dict, for error messages that list the
/// known names in a stable order.
pub static RESOURCES: LazyLock<BTreeMap<&'static str, Resource>> = LazyLock::new(|| {
    BTreeMap::from([
        ("sites", Resource {
            api_key_path: Some("sites"),
            readonly: true,
            columns: vec![col("name", "Name"), col("desc", "Description"),
                       colk("num_ap", "APs", "number"), colk("num_sta", "Clients", "number")],
            ..base("Sites", "self/sites")
        }),
        ("devices", Resource {
            api_key_path: Some("sites/{site}/devices"),
            readonly: true,
            columns: vec![col("name", "Name"), col("model", "Model"),
                       col("ip", "IP"), col("mac", "MAC"),
                       colk("state", "State", "status"),
                       colk("led_override", "LED", "led"),
                       colk("uptime", "Uptime", "uptime"),
                       col("version", "Firmware")],
            ..base("Devices", "s/{site}/stat/device")
        }),
        ("clients", Resource {
            api_key_path: Some("sites/{site}/clients"),
            readonly: true,
            columns: vec![col("hostname", "Hostname"), col("name", "Name"),
                       col("ip", "IP"), col("mac", "MAC"),
                       col("essid", "SSID"), colk("signal", "Signal", "number"),
                       colk("blocked", "Blocked", "bool")],
            ..base("Clients", "s/{site}/stat/sta")
        }),
        ("wlans", Resource {
            columns: vec![col("name", "Name"), colk("enabled", "Enabled", "bool"),
                       col("security", "Security"), col("wlan_band", "Band"),
                       col("networkconf_id", "Network")],
            fields: vec!["name", "enabled", "security", "wpa_mode", "wpa_enc",
                      "passphrase", "networkconf_id", "wlan_band", "hide_ssid",
                      "is_guest", "usergroup_id", "vlan_enabled", "vlan",
                      "mac_filter_enabled", "mac_filter_policy", "mac_filter_list",
                      "schedule_enabled", "schedule", "schedule_reversed",
                      "schedule_with_duration"],
            ..base("WLANs", "s/{site}/rest/wlanconf")
        }),
        ("networks", Resource {
            columns: vec![col("name", "Name"), col("purpose", "Purpose"),
                       colk("vlan_enabled", "VLAN", "bool"), colk("vlan", "VLAN ID", "number"),
                       col("ip_subnet", "Subnet"), colk("dhcpd_enabled", "DHCP", "bool"),
                       col("domain_name", "Domain")],
            fields: vec!["name", "purpose", "vlan_enabled", "vlan", "ip_subnet",
                      "dhcpd_enabled", "dhcpd_start", "dhcpd_stop", "domain_name",
                      "dhcpd_dns_enabled", "dhcpd_dns_1", "dhcpd_dns_2",
                      "dhcp_relay_enabled", "dhcpguard_enabled", "ipv6_interface_type",
                      "enabled"],
            ..base("Networks", "s/{site}/rest/networkconf")
        }),
        ("port_profiles", Resource {
            columns: vec![col("name", "Name"), col("native_networkconf_id", "Native network"),
                       colk("tagged_networkconf_ids", "Tagged networks", "list"),
                       col("poe_mode", "PoE"), col("speed", "Speed"),
                       colk("stp_port_mode", "STP", "bool")],
            fields: vec!["name", "native_networkconf_id", "tagged_networkconf_ids",
                      "poe_mode", "speed", "full_duplex", "stp_port_mode",
                      "egress_rate_limit_kbps_enabled", "egress_rate_limit_kbps",
                      "autoneg", "port_security_enabled", "port_security_mac_address"],
            ..base("Switch port profiles", "s/{site}/rest/portconf")
        }),
        ("firewall_rules", Resource {
            columns: vec![col("ruleset", "Ruleset"), col("action", "Action"),
                       col("name", "Name"), colk("enabled", "Enabled", "bool"),
                       col("src_address", "Source"), col("dst_address", "Destination"),
                       col("protocol", "Protocol")],
            fields: vec!["name", "enabled", "ruleset", "action", "protocol",
                      "src_address", "src_networkconf_id", "src_firewallgroup_ids",
                      "dst_address", "dst_networkconf_id", "dst_firewallgroup_ids",
                      "dst_port", "src_port", "logging", "setting_preference"],
            ..base("Firewall rules", "s/{site}/rest/firewallrule")
        }),
        ("user_groups", Resource {
            columns: vec![col("name", "Name"), colk("qos_rate_max_down", "Down kbps", "number"),
                       colk("qos_rate_max_up", "Up kbps", "number")],
            fields: vec!["name", "qos_rate_max_down", "qos_rate_max_up"],
            ..base("User groups", "s/{site}/rest/usergroup")
        }),
        ("radius_profiles", Resource {
            columns: vec![col("name", "Name"), colk("auth_servers", "Auth servers", "list")],
            fields: vec!["name", "auth_servers", "acct_servers", "use_usg_auth_server",
                      "vlan_enabled", "vlan_wlan_mode", "interim_update_interval"],
            ..base("RADIUS profiles", "s/{site}/rest/radiusprofile")
        }),
        ("firewall_groups", Resource {
            columns: vec![col("name", "Name"), col("group_type", "Type"),
                       colk("group_members", "Members", "list")],
            fields: vec!["name", "group_type", "group_members"],
            ..base("Firewall groups", "s/{site}/rest/firewallgroup")
        }),
        ("port_forwards", Resource {
            columns: vec![col("name", "Name"), colk("enabled", "Enabled", "bool"),
                       col("proto", "Protocol"), col("dst", "Destination"),
                       col("dst_port", "Dst port"), col("fwd", "Forward to"),
                       col("fwd_port", "Fwd port")],
            fields: vec!["name", "enabled", "proto", "src", "src_port", "dst",
                      "dst_port", "fwd", "fwd_port", "snat", "log", "restrict"],
            ..base("Port forwards", "s/{site}/rest/portforward")
        }),
        ("known_clients", Resource {
            columns: vec![col("name", "Name"), col("hostname", "Hostname"),
                       col("mac", "MAC"), colk("fixed_ip_addresses", "Fixed IPs", "list"),
                       colk("blocked", "Blocked", "bool"), colk("is_guest", "Guest", "bool")],
            fields: vec!["name", "note", "blocked", "use_fixedip", "fixed_ip_addresses"],
            ..base("Known clients", "s/{site}/rest/user")
        }),
        ("admins", Resource {
            readonly: true,
            columns: vec![col("name", "Name"), col("email", "Email"), col("role", "Role")],
            ..base("Administrators", "s/{site}/rest/admin")
        }),
        ("rogue_aps", Resource {
            readonly: true,
            columns: vec![col("ssid", "SSID"), col("bssid", "BSSID"),
                       colk("signal", "Signal", "number"), col("band", "Band"),
                       col("security", "Security")],
            ..base("Neighbouring APs", "s/{site}/stat/rogueap")
        }),
        ("site_stats_daily", Resource {
            readonly: true,
            timespan_hours: Some(24),
            columns: vec![colk("xtime", "Time", "epoch"),
                       colk("wan_rx_bytes", "WAN down", "number"),
                       colk("wan_tx_bytes", "WAN up", "number"),
                       colk("num_sta", "Clients", "number")],
            ..base("Daily site stats", "s/{site}/stat/report/daily.site")
        }),
        ("sessions", Resource {
            readonly: true,
            timespan_hours: Some(24),
            columns: vec![colk("start", "Started", "epoch"), col("proto_name", "Protocol"),
                       col("src_ip", "Source"), colk("src_port", "Sport", "number"),
                       col("dst_ip", "Destination"), colk("dst_port", "Dport", "number"),
                       colk("bytes", "Bytes", "number")],
            ..base("Recent sessions", "s/{site}/stat/sessions")
        }),
        ("system_settings", Resource {
            readonly: true,
            columns: vec![col("key", "Section")],
            ..base("System settings", "s/{site}/get/setting")
        }),
        ("wlan_groups", Resource {
            columns: vec![col("name", "Name")],
            fields: vec!["name"],
            ..base("WLAN groups", "s/{site}/rest/wlangroup")
        }),
        ("static_routes", Resource {
            columns: vec![col("name", "Name"), colk("enabled", "Enabled", "bool"),
                       col("static-route_network", "Destination"),
                       col("static-route_nexthop", "Next hop"),
                       col("static-route_type", "Type")],
            fields: vec!["name", "enabled", "type", "static-route_network",
                      "static-route_nexthop", "static-route_interface",
                      "static-route_distance", "static-route_type"],
            ..base("Static routes", "s/{site}/rest/routing")
        }),
        ("dynamic_dns", Resource {
            columns: vec![col("service", "Service"), col("host_name", "Hostname"),
                       col("server", "Server"), col("interface", "Interface")],
            fields: vec!["service", "host_name", "server", "login", "x_password",
                      "interface", "custom_service"],
            ..base("Dynamic DNS", "s/{site}/rest/dynamicdns")
        }),
        ("guests", Resource {
            readonly: true,
            columns: vec![col("name", "Name"), col("mac", "MAC"),
                       colk("start", "Authorized", "epoch"),
                       colk("end", "Expires", "epoch"),
                       col("authorized_by", "By")],
            ..base("Guest authorizations", "s/{site}/stat/guest")
        }),
        ("ap_stats_daily", Resource {
            readonly: true,
            timespan_hours: Some(24),
            columns: vec![colk("xtime", "Time", "epoch"),
                       colk("rx_bytes", "Rx", "number"), colk("tx_bytes", "Tx", "number")],
            ..base("Daily AP stats", "s/{site}/stat/report/daily.ap")
        }),
        ("gateway_stats_daily", Resource {
            readonly: true,
            timespan_hours: Some(24),
            columns: vec![colk("xtime", "Time", "epoch"),
                       colk("wan_rx_bytes", "WAN down", "number"),
                       colk("wan_tx_bytes", "WAN up", "number")],
            ..base("Daily gateway stats", "s/{site}/stat/report/daily.gw")
        }),
        ("ap_groups", Resource {
            v2: true,
            columns: vec![col("name", "Name"), colk("device_macs", "Devices", "list")],
            fields: vec!["name", "device_macs"],
            ..base("AP groups", "v2/site/{site}/apgroups")
        }),
        ("traffic_rules", Resource {
            v2: true,
            columns: vec![col("name", "Name"), colk("enabled", "Enabled", "bool"),
                       col("action", "Action"), col("description", "Description")],
            fields: vec!["name", "enabled", "action", "description",
                      "matching_target", "network_ids", "domains",
                      "ip_addresses", "ip_ranges", "regions",
                      "bandwidth_limit", "schedule"],
            ..base("Traffic rules", "v2/site/{site}/trafficrules")
        }),
        ("traffic_routes", Resource {
            v2: true,
            columns: vec![col("name", "Name"), colk("enabled", "Enabled", "bool"),
                       col("description", "Description")],
            fields: vec!["name", "enabled", "description", "matching_target",
                      "target_devices", "network_id", "domains",
                      "kill_switch_enabled"],
            ..base("Traffic routes", "v2/site/{site}/trafficroutes")
        }),
        ("hotspot_packages", Resource {
            columns: vec![col("name", "Name"), colk("hours", "Hours", "number"),
                       colk("amount", "Price", "number"), col("currency", "Currency")],
            fields: vec!["name", "hours", "index", "amount", "charged_as",
                      "currency", "limit_down", "limit_up", "limit_quota"],
            ..base("Hotspot packages", "s/{site}/rest/hotspotpackage")
        }),
        ("hotspot_operators", Resource {
            columns: vec![col("name", "Name"), col("note", "Note")],
            fields: vec!["name", "x_password", "note"],
            ..base("Hotspot operators", "s/{site}/rest/hotspotop")
        }),
        ("hotspot_accounts", Resource {
            columns: vec![col("name", "Name"), col("note", "Note")],
            fields: vec!["name", "x_password", "note"],
            ..base("Hotspot accounts", "s/{site}/rest/account")
        }),
        ("vouchers", Resource {
            readonly: true,
            columns: vec![col("code", "Code"), colk("duration", "Minutes", "number"),
                       colk("quota", "Quota", "number"), colk("used", "Used", "number"),
                       col("note", "Note")],
            ..base("Guest vouchers", "s/{site}/stat/voucher")
        }),
        ("client_history", Resource {
            list_method: Some("POST"),
            list_payload: Some(json!({"within": 8760})),
            readonly: true,
            columns: vec![col("hostname", "Hostname"), col("name", "Name"),
                       col("mac", "MAC"), colk("last_seen", "Last seen", "epoch"),
                       colk("rx_bytes", "Rx", "number"), colk("tx_bytes", "Tx", "number")],
            ..base("Client history", "s/{site}/stat/alluser")
        }),
        ("dpi_stats", Resource {
            readonly: true,
            columns: vec![col("cat", "Category"), colk("apps", "Apps", "list")],
            ..base("DPI stats", "s/{site}/stat/dpi")
        }),
        ("snmp_settings", Resource {
            settings_key: Some("snmp"),
            set_path: Some("s/{site}/set/setting/snmp"),
            columns: vec![col("key", "Section"), colk("snmp_enabled", "Enabled", "bool")],
            fields: vec!["snmp_enabled", "community", "location", "contact"],
            ..base("SNMP settings", "s/{site}/get/setting")
        }),
        ("ntp_settings", Resource {
            settings_key: Some("ntp"),
            set_path: Some("s/{site}/set/setting/ntp"),
            columns: vec![col("key", "Section"), colk("ntp_enabled", "Enabled", "bool")],
            fields: vec!["ntp_enabled", "ntp_servers"],
            ..base("NTP settings", "s/{site}/get/setting")
        }),
        ("syslog_settings", Resource {
            settings_key: Some("rsyslogd"),
            set_path: Some("s/{site}/set/setting/rsyslogd"),
            columns: vec![col("key", "Section"), colk("enabled", "Enabled", "bool"),
                       col("ip", "Server")],
            fields: vec!["enabled", "ip", "contents", "log_all_contents",
                      "netconsole_enabled", "netconsole_host", "netconsole_port",
                      "debug"],
            ..base("Remote syslog settings", "s/{site}/get/setting")
        }),
        ("mgmt_settings", Resource {
            settings_key: Some("mgmt"),
            set_path: Some("s/{site}/set/setting/mgmt"),
            columns: vec![col("key", "Section"), colk("ssh_enabled", "SSH", "bool")],
            fields: vec!["ssh_enabled", "ssh_port"],
            ..base("Device management settings", "s/{site}/get/setting")
        }),
        ("events", Resource {
            readonly: true,
            columns: vec![colk("time", "Time", "epoch"), col("key", "Event"),
                       col("msg", "Message"), col("subsystem", "Subsystem")],
            ..base("Events", "s/{site}/stat/event")
        }),
        ("alerts", Resource {
            readonly: true,
            columns: vec![colk("time", "Time", "epoch"), col("key", "Alert"),
                       col("msg", "Message"), colk("archived", "Archived", "bool")],
            ..base("Alerts", "s/{site}/stat/alarm")
        }),
        ("site_settings", Resource {
            set_path: Some("s/{site}/set/site"),
            singleton: true,
            columns: vec![col("name", "Site"), col("desc", "Description"),
                       colk("advanced_feature_enabled", "Advanced features", "bool"),
                       col("country", "Country")],
            ..base("Site settings", "s/{site}/get/site")
        }),
    ])
});

pub fn resource(name: &str) -> Result<&'static Resource, crate::UnifiError> {
    RESOURCES.get(name).ok_or_else(|| {
        crate::UnifiError::new(format!(
            "unknown resource '{}' (known: {})",
            name,
            known_names()
        ))
    })
}

/// Sorted list of known resource names, as the Python helper prints it.
pub fn known_names() -> String {
    RESOURCES.keys().map(|k| *k).collect::<Vec<_>>().join(", ")
}

/// The registry published to the frontend: label, columns, editable fields
/// and the read-only flags.
pub fn registry_json() -> Value {
    let mut out = serde_json::Map::new();
    for (name, resource) in RESOURCES.iter() {
        out.insert((*name).to_string(), resource.to_json());
    }
    Value::Object(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn table_covers_every_python_entry() {
        // 39 entries in unifi_api.py's RESOURCES dict.
        assert_eq!(RESOURCES.len(), 39, "registry entry count changed");
        for name in ["sites", "devices", "clients", "wlans", "networks",
                     "port_profiles", "firewall_rules", "user_groups",
                     "radius_profiles", "firewall_groups", "port_forwards",
                     "known_clients", "admins", "rogue_aps", "site_stats_daily",
                     "sessions", "system_settings", "wlan_groups", "static_routes",
                     "dynamic_dns", "guests", "ap_stats_daily", "gateway_stats_daily",
                     "ap_groups", "traffic_rules", "traffic_routes",
                     "hotspot_packages", "hotspot_operators", "hotspot_accounts",
                     "vouchers", "client_history", "dpi_stats", "snmp_settings",
                     "ntp_settings", "syslog_settings", "mgmt_settings",
                     "events", "alerts", "site_settings"] {
            assert!(RESOURCES.contains_key(name), "missing {}", name);
        }
    }

    #[test]
    fn registry_json_shape() {
        let registry = registry_json();
        assert!(registry["devices"]["readonly"].as_bool().unwrap());
        assert!(!registry["wlans"]["readonly"].as_bool().unwrap());
        let keys: Vec<&str> = registry["wlans"]["columns"].as_array().unwrap()
            .iter().map(|c| c["key"].as_str().unwrap()).collect();
        assert!(keys.contains(&"name"));
        assert_eq!(registry["wlans"]["label"], "WLANs");
    }

    #[test]
    fn unknown_resource_error_lists_known_names() {
        let error = resource("nope").unwrap_err();
        assert!(error.message.starts_with("unknown resource 'nope' (known: "));
        assert!(error.message.contains("alerts"));
    }
}
