{# The rc.d scripts read /etc/rc.conf.d, so enabling the console proxy in
   the plugin settings must persist to boot exactly like ddclient does. #}
{% if not helpers.empty('OPNsense.UnifiFrontend.console.enabled') %}
unifi_frontend_proxy_enable="YES"
{% else %}
unifi_frontend_proxy_enable="NO"
{% endif %}
