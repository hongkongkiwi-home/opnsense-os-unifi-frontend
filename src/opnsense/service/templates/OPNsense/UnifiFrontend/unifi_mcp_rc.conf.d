{# The rc.d scripts read /etc/rc.conf.d, so enabling the MCP server in the
   plugin settings must persist to boot exactly like ddclient does. #}
{% if not helpers.empty('OPNsense.UnifiFrontend.mcp.enabled') %}
unifi_frontend_mcp_enable="YES"
{% else %}
unifi_frontend_mcp_enable="NO"
{% endif %}
