{{/*
Chart and resource names.
*/}}
{{- define "stargate.name" -}}
{{- default .Chart.Name .Values.nameOverride | trunc 63 | trimSuffix "-" -}}
{{- end -}}

{{- define "stargate.fullname" -}}
{{- if .Values.fullnameOverride -}}
{{- .Values.fullnameOverride | trunc 63 | trimSuffix "-" -}}
{{- else -}}
{{- $name := default .Chart.Name .Values.nameOverride -}}
{{- if contains $name .Release.Name -}}
{{- .Release.Name | trunc 63 | trimSuffix "-" -}}
{{- else -}}
{{- printf "%s-%s" .Release.Name $name | trunc 63 | trimSuffix "-" -}}
{{- end -}}
{{- end -}}
{{- end -}}

{{- define "stargate.chart" -}}
{{- printf "%s-%s" .Chart.Name .Chart.Version | replace "+" "_" | trunc 63 | trimSuffix "-" -}}
{{- end -}}

{{- define "stargate.image" -}}
{{- if .Values.image.digest -}}
{{- printf "%s@%s" .Values.image.repository .Values.image.digest -}}
{{- else -}}
{{- printf "%s:%s" .Values.image.repository (.Values.image.tag | default .Chart.AppVersion) -}}
{{- end -}}
{{- end -}}

{{/* Public identity plus explicitly permitted internal Service names. */}}
{{- define "stargate.iamHosts" -}}
{{- $hosts := list (lower .Values.traefik.identityHost) -}}
{{- if and .Values.traefik.adminHost (ne (lower .Values.traefik.adminHost) (lower .Values.traefik.identityHost)) -}}
  {{- $hosts = append $hosts (trimSuffix "." (lower .Values.traefik.adminHost)) -}}
{{- end -}}
{{- range .Values.traefik.internalIamHosts -}}
  {{- $hosts = append $hosts (trimSuffix "." (lower .)) -}}
{{- end -}}
{{- join "," $hosts -}}
{{- end -}}

{{/* Hostname that serves the Console and the admin plane. */}}
{{- define "stargate.adminHost" -}}
{{- default .Values.traefik.identityHost .Values.traefik.adminHost -}}
{{- end -}}

{{/* Declared listener names in `LISTENERS` order. */}}
{{- define "stargate.listenerNames" -}}
{{- $names := list -}}
{{- range .Values.listeners -}}
  {{- $names = append $names (lower .name) -}}
{{- end -}}
{{- join "," $names -}}
{{- end -}}

{{/* Service of one declared listener. */}}
{{- define "stargate.listenerServiceName" -}}
{{- printf "%s-%s" (include "stargate.fullname" .root) (lower .name) | trunc 63 | trimSuffix "-" -}}
{{- end -}}

{{/* Service that serves a plane: the first declared listener with it, else the implicit one. */}}
{{- define "stargate.planeServiceName" -}}
{{- $plane := .plane -}}
{{- $service := include "stargate.fullname" .root -}}
{{- $found := false -}}
{{- range .root.Values.listeners -}}
  {{- if and (not $found) (has $plane .planes) -}}
    {{- $found = true -}}
    {{- $service = include "stargate.listenerServiceName" (dict "root" $.root "name" .name) -}}
  {{- end -}}
{{- end -}}
{{- $service -}}
{{- end -}}

{{/* Port of the first declared listener that serves a plane, else service.port. */}}
{{- define "stargate.planeServicePort" -}}
{{- $plane := .plane -}}
{{- $port := .root.Values.service.port -}}
{{- $found := false -}}
{{- range .root.Values.listeners -}}
  {{- if and (not $found) (has $plane .planes) -}}
    {{- $found = true -}}
    {{- $port = .port -}}
  {{- end -}}
{{- end -}}
{{- $port -}}
{{- end -}}

{{/* Name and port of the management listener the probes use. */}}
{{- define "stargate.managementListenerName" -}}
{{- range .Values.listeners -}}
  {{- if has "management" .planes -}}{{- .name -}}{{- end -}}
{{- end -}}
{{- end -}}

{{- define "stargate.managementPort" -}}
{{- range .Values.listeners -}}
  {{- if has "management" .planes -}}{{- .port -}}{{- end -}}
{{- end -}}
{{- end -}}

{{/* Traefik ServersTransport shared by every route to Stargate. */}}
{{- define "stargate.serversTransportName" -}}
{{- printf "%s-transport" (include "stargate.fullname" .) | trunc 63 | trimSuffix "-" -}}
{{- end -}}

{{/*
Labels. Hook and test pods intentionally use different `name` labels so
the Service selector can never route traffic to them.
*/}}
{{- define "stargate.commonLabels" -}}
{{- $labels := deepCopy (default (dict) .Values.commonLabels) -}}
{{- $_ := set $labels "helm.sh/chart" (include "stargate.chart" .) -}}
{{- $_ := set $labels "app.kubernetes.io/managed-by" .Release.Service -}}
{{- if .Chart.AppVersion -}}
{{- $_ := set $labels "app.kubernetes.io/version" .Chart.AppVersion -}}
{{- end -}}
{{ toYaml $labels }}
{{- end -}}

{{- define "stargate.selectorLabels" -}}
{{- $labels := dict
  "app.kubernetes.io/name" (include "stargate.name" .)
  "app.kubernetes.io/instance" .Release.Name
-}}
{{ toYaml $labels }}
{{- end -}}

{{- define "stargate.labels" -}}
{{- $labels := mergeOverwrite
  (include "stargate.commonLabels" . | fromYaml)
  (include "stargate.selectorLabels" . | fromYaml)
  (dict "app.kubernetes.io/component" "server")
-}}
{{ toYaml $labels }}
{{- end -}}

{{- define "stargate.bootstrapLabels" -}}
{{- $labels := mergeOverwrite
  (include "stargate.commonLabels" . | fromYaml)
  (dict
    "app.kubernetes.io/name" (printf "%s-bootstrap" (include "stargate.name" .) | trunc 63 | trimSuffix "-")
    "app.kubernetes.io/instance" .Release.Name
    "app.kubernetes.io/component" "bootstrap"
  )
-}}
{{ toYaml $labels }}
{{- end -}}

{{- define "stargate.configImportLabels" -}}
{{- $labels := mergeOverwrite
  (include "stargate.commonLabels" . | fromYaml)
  (dict
    "app.kubernetes.io/name" (printf "%s-config-import" (include "stargate.name" . | trunc 49 | trimSuffix "-"))
    "app.kubernetes.io/instance" .Release.Name
    "app.kubernetes.io/component" "config-import"
  )
-}}
{{ toYaml $labels }}
{{- end -}}

{{- define "stargate.migrationsLabels" -}}
{{- $serverName := include "stargate.name" . -}}
{{- $jobName := printf "%s-migrations" ($serverName | trunc 52 | trimSuffix "-") -}}
{{- if eq $jobName $serverName -}}
  {{- $jobName = printf "%s-migratejob" ($serverName | trunc 52 | trimSuffix "-") -}}
{{- end -}}
{{- $labels := mergeOverwrite
  (include "stargate.commonLabels" . | fromYaml)
  (dict
    "app.kubernetes.io/name" $jobName
    "app.kubernetes.io/instance" .Release.Name
    "app.kubernetes.io/component" "migrations"
  )
-}}
{{ toYaml $labels }}
{{- end -}}

{{- define "stargate.testLabels" -}}
{{- $labels := mergeOverwrite
  (include "stargate.commonLabels" . | fromYaml)
  (dict
    "app.kubernetes.io/name" (printf "%s-test" (include "stargate.name" .) | trunc 63 | trimSuffix "-")
    "app.kubernetes.io/instance" .Release.Name
    "app.kubernetes.io/component" "test"
  )
-}}
{{ toYaml $labels }}
{{- end -}}

{{/*
Referenced resource names.
*/}}
{{- define "stargate.configImportName" -}}
{{- printf "%s-config-import" (include "stargate.fullname" . | trunc 49 | trimSuffix "-") -}}
{{- end -}}

{{- define "stargate.migrationsName" -}}
{{- printf "%s-migrations" (include "stargate.fullname" . | trunc 52 | trimSuffix "-") -}}
{{- end -}}

{{- define "stargate.migrationsEnvName" -}}
{{- printf "%s-migrations-env" (include "stargate.fullname" . | trunc 48 | trimSuffix "-") -}}
{{- end -}}

{{- define "stargate.runtimeConfigData" -}}
{{- range $key, $value := .Values.runtimeConfig.data }}
{{ $key }}: {{ $value | quote }}
{{- end -}}
{{- end -}}

{{- define "stargate.runtimeSecretData" -}}
{{- range $key, $value := .Values.runtimeSecret.stringData }}
{{ $key }}: {{ $value | quote }}
{{- end -}}
{{- end -}}

{{/* Keep protected and ambiguous paths out of public identity routes. */}}
{{- define "stargate.adminPathRule" -}}
(PathPrefix(`/admin`) || PathPrefix(`/stargate`) || PathRegexp(`(?i)(//|%|(^|/)[.]{1,2}(/|$)|^/(admin|stargate))`))
{{- end -}}

{{- define "stargate.rateLimitName" -}}
{{- printf "%s-rate-limit" (include "stargate.fullname" . | trunc 52 | trimSuffix "-") -}}
{{- end -}}

{{/* Apply the independent IP limit to all public/admin/gRPC routes. */}}
{{- define "stargate.ingressRouteMiddlewares" -}}
{{- if or .root.Values.traefik.rateLimit.enabled .admin -}}
middlewares:
  {{- if .root.Values.traefik.rateLimit.enabled }}
  - name: {{ include "stargate.rateLimitName" .root }}
  {{- end }}
  {{- if .admin }}
  - name: {{ include "stargate.adminAllowListName" .root }}
  {{- end }}
{{- end -}}
{{- end -}}

{{- define "stargate.adminAllowListName" -}}
{{- printf "%s-admin-allowlist" (include "stargate.fullname" . | trunc 47 | trimSuffix "-") -}}
{{- end -}}

{{- define "stargate.serviceAccountName" -}}
{{- if .Values.serviceAccount.create -}}
{{- default (include "stargate.fullname" .) .Values.serviceAccount.name -}}
{{- else -}}
{{- default "default" .Values.serviceAccount.name -}}
{{- end -}}
{{- end -}}

{{- define "stargate.runtimeConfigName" -}}
{{- if .Values.runtimeConfig.existingConfigMap -}}
{{- .Values.runtimeConfig.existingConfigMap -}}
{{- else -}}
{{- printf "%s-runtime" (include "stargate.fullname" .) | trunc 63 | trimSuffix "-" -}}
{{- end -}}
{{- end -}}

{{- define "stargate.runtimeSecretName" -}}
{{- if .Values.runtimeSecret.existingSecret -}}
{{- .Values.runtimeSecret.existingSecret -}}
{{- else -}}
{{- printf "%s-runtime" (include "stargate.fullname" .) | trunc 63 | trimSuffix "-" -}}
{{- end -}}
{{- end -}}

{{- define "stargate.gatewayConfigName" -}}
{{- if .Values.gatewayConfig.existingConfigMap -}}
{{- .Values.gatewayConfig.existingConfigMap -}}
{{- else -}}
{{- printf "%s-gateway" (include "stargate.fullname" .) | trunc 63 | trimSuffix "-" -}}
{{- end -}}
{{- end -}}

{{- define "stargate.persistenceClaimName" -}}
{{- if .Values.persistence.existingClaim -}}
{{- .Values.persistence.existingClaim -}}
{{- else -}}
{{- printf "%s-data" (include "stargate.fullname" .) | trunc 63 | trimSuffix "-" -}}
{{- end -}}
{{- end -}}

{{/*
JWT_ALGORITHM from the chart's runtime ConfigMap, upper-cased; empty when unset
(the server then uses the active key's algorithm).
*/}}
{{- define "stargate.jwtAlgorithm" -}}
{{- upper (toString (default "" (get (default (dict) .Values.runtimeConfig.data) "JWT_ALGORITHM"))) -}}
{{- end -}}

{{/*
Mount point of the Secret holding JWT key `<kid>`; the server reads its keyring
from .stargate/jwks/keys/ under the image's /app working directory.
*/}}
{{- define "stargate.jwtKeyPath" -}}
{{- printf "/app/.stargate/jwks/keys/%s" . -}}
{{- end -}}

{{/*
Cross-field validation that JSON Schema cannot express.
*/}}
{{- define "stargate.validateValues" -}}
{{- $mode := .Values.deployment.mode -}}
{{- if eq $mode "edge" -}}
  {{- if .Values.autoscaling.enabled -}}
    {{- fail "deployment.mode=edge requires autoscaling.enabled=false" -}}
  {{- end -}}
  {{- if ne (int .Values.replicaCount) 1 -}}
    {{- fail "deployment.mode=edge requires replicaCount=1" -}}
  {{- end -}}
  {{- if not .Values.persistence.enabled -}}
    {{- fail "deployment.mode=edge requires persistence.enabled=true for SQLite, local state, and signing keys" -}}
  {{- end -}}
  {{- $dataPath := .Values.persistence.mountPath -}}
  {{- $dataMount := clean $dataPath -}}
  {{- $seedMounts := dict "gatewayConfig.mountPath" .Values.gatewayConfig.mountPath -}}
  {{- if .Values.internalContext.enabled -}}
    {{- $_ := set $seedMounts "internalContext.mountPath" .Values.internalContext.mountPath -}}
  {{- end -}}
  {{- range $setting, $mount := $seedMounts -}}
    {{- $seedMount := clean $mount -}}
    {{- if or (eq $dataMount $seedMount) (hasPrefix (printf "%s/" (trimSuffix "/" $dataMount)) $seedMount) (hasPrefix (printf "%s/" (trimSuffix "/" $seedMount)) $dataMount) -}}
      {{- fail (printf "persistence.mountPath %q must not be equal to, nested in, or a parent of %s %q" $dataPath $setting $mount) -}}
    {{- end -}}
  {{- end -}}
{{- else if eq $mode "cluster" -}}
  {{- if .Values.persistence.enabled -}}
    {{- fail "deployment.mode=cluster requires persistence.enabled=false; shared state belongs in PostgreSQL and Redis" -}}
  {{- end -}}
  {{- if and (not .Values.runtimeSecret.create) (empty .Values.runtimeSecret.existingSecret) -}}
    {{- fail "deployment.mode=cluster requires runtimeSecret.existingSecret or runtimeSecret.create=true" -}}
  {{- end -}}
{{- else -}}
  {{- fail (printf "unsupported deployment.mode %q: expected \"edge\" or \"cluster\"" $mode) -}}
{{- end -}}

{{/*
Declared listeners: each one is a name, a port, its planes, and who may reach
it. The chart generates the server variables, one Service per listener, the
per-port NetworkPolicy, and the probes.
*/}}
{{- $listeners := default (list) .Values.listeners -}}
{{- $trustedListener := false -}}
{{- if $listeners -}}
  {{- if .Values.trustedProxies -}}
    {{- fail "trustedProxies is the implicit listener's setting; with listeners set listeners[].trustedProxies" -}}
  {{- end -}}
  {{- if not .Values.issuer -}}
    {{- fail "listeners require issuer: a declared listener does not read PORT, so the server needs JWT_ISSUER explicitly" -}}
  {{- end -}}
  {{- if ne .Values.service.type "ClusterIP" -}}
    {{- fail "service.type is the implicit listener's Service; with listeners every Service is ClusterIP and the ingress exposes them" -}}
  {{- end -}}
  {{- $names := list -}}
  {{- $ports := list -}}
  {{- $managers := list -}}
  {{- range $listener := $listeners -}}
    {{- $name := lower (toString $listener.name) -}}
    {{- if not (regexMatch "^[a-z][a-z0-9]{0,31}$" $name) -}}
      {{- fail (printf "listeners: invalid name %q: use 1 to 32 ASCII letters or digits, starting with a letter" $listener.name) -}}
    {{- end -}}
    {{- if has $name $names -}}
      {{- fail (printf "listeners: %q is declared twice (names are compared case-insensitively)" $name) -}}
    {{- end -}}
    {{- $names = append $names $name -}}
    {{- $port := int $listener.port -}}
    {{- if or (lt $port 1) (gt $port 65535) -}}
      {{- fail (printf "listeners[%s].port must be between 1 and 65535" $name) -}}
    {{- end -}}
    {{- if has $port $ports -}}
      {{- fail (printf "listeners: port %d is used twice" $port) -}}
    {{- end -}}
    {{- $ports = append $ports $port -}}
    {{- $planes := default (list) $listener.planes -}}
    {{- if not $planes -}}
      {{- fail (printf "listeners[%s].planes must name at least one plane" $name) -}}
    {{- end -}}
    {{- range $plane := $planes -}}
      {{- if not (has $plane (list "management" "identity" "admin" "gateway")) -}}
        {{- fail (printf "listeners[%s].planes: unknown plane %q; expected management, identity, admin, or gateway" $name $plane) -}}
      {{- end -}}
    {{- end -}}
    {{- if has "management" $planes -}}
      {{- if ne (len $planes) 1 -}}
        {{- fail (printf "listeners[%s]: the management plane must be alone on its listener" $name) -}}
      {{- end -}}
      {{- $managers = append $managers $name -}}
      {{- if and (hasKey $listener "tls") $listener.tls -}}
        {{- fail (printf "listeners[%s]: the management listener never terminates TLS: probes carry no secret" $name) -}}
      {{- end -}}
    {{- end -}}
    {{- if hasKey $listener "ipv6Prefix" -}}
      {{- $prefix := int $listener.ipv6Prefix -}}
      {{- if or (lt $prefix 48) (gt $prefix 128) -}}
        {{- fail (printf "listeners[%s].ipv6Prefix must be between 48 and 128" $name) -}}
      {{- end -}}
    {{- end -}}
    {{- if hasKey $listener "maxConnections" -}}
      {{- if lt (int $listener.maxConnections) 1 -}}
        {{- fail (printf "listeners[%s].maxConnections must be a positive number of concurrent connections" $name) -}}
      {{- end -}}
    {{- end -}}
    {{- if $listener.trustedProxies -}}
      {{- $trustedListener = true -}}
    {{- end -}}
  {{- end -}}
  {{- if ne (len $managers) 1 -}}
    {{- fail "listeners require exactly one management-only listener: the chart points startup, liveness, and readiness at it" -}}
  {{- end -}}
  {{- if and $trustedListener (not .Values.networkPolicy.enabled) -}}
    {{- fail "a listener with trustedProxies requires networkPolicy.enabled=true: without a NetworkPolicy anyone reaching the port could forge the client address" -}}
  {{- end -}}
  {{- if and $trustedListener .Values.networkPolicy.enabled (not (has "Ingress" .Values.networkPolicy.policyTypes)) -}}
    {{- fail "a listener with trustedProxies requires Ingress in networkPolicy.policyTypes" -}}
  {{- end -}}
  {{- if .Values.networkPolicy.enabled -}}
    {{- if .Values.networkPolicy.ingress -}}
      {{- fail "networkPolicy.ingress is the implicit listener's rule list; with listeners every port is restricted by listeners[].clients" -}}
    {{- end -}}
    {{- range $listener := $listeners -}}
      {{- if and $listener.trustedProxies (not $listener.clients) -}}
        {{- fail (printf "listeners[%s] trusts proxies but declares no clients: restrict its port to the ingress pods" $listener.name) -}}
      {{- end -}}
      {{- if and (has "management" $listener.planes) (not $listener.clients) -}}
        {{- fail (printf "listeners[%s] declares no clients: the NetworkPolicy would deny the kubelet probes" $listener.name) -}}
      {{- end -}}
    {{- end -}}
  {{- end -}}
  {{- range $probe := list "startup" "liveness" "readiness" -}}
    {{- $value := index $.Values.probes $probe -}}
    {{- if and $value.enabled (not (get $value "httpGet")) -}}
      {{- fail (printf "probes.%s must use httpGet: with listeners the chart points it at the management listener" $probe) -}}
    {{- end -}}
  {{- end -}}
  {{- if .Values.traefik.enabled -}}
    {{- $served := list -}}
    {{- range $listener := $listeners -}}
      {{- range $plane := $listener.planes -}}
        {{- $served = append $served $plane -}}
      {{- end -}}
    {{- end -}}
    {{- if not (has "identity" $served) -}}
      {{- fail "traefik.enabled=true needs a listener that serves the identity plane" -}}
    {{- end -}}
    {{- if not (has "admin" $served) -}}
      {{- fail "traefik.enabled=true needs a listener that serves the admin plane for the Console and /admin" -}}
    {{- end -}}
    {{- if and .Values.traefik.apiHosts (not (has "gateway" $served)) -}}
      {{- fail "traefik.apiHosts need a listener that serves the gateway plane" -}}
    {{- end -}}
    {{- $adminHost := lower (include "stargate.adminHost" .) -}}
    {{- $identityHost := lower .Values.traefik.identityHost -}}
    {{- if .Values.traefik.adminEntryPoint -}}
      {{- if eq $adminHost $identityHost -}}
        {{- fail "traefik.adminEntryPoint requires a separate traefik.adminHost: the identity host keeps /auth and /oauth on the public entrypoint" -}}
      {{- end -}}
    {{- end -}}
    {{- if ne $adminHost $identityHost -}}
      {{- $identityListener := dict -}}
      {{- range $listener := $listeners -}}
        {{- if and (not (get $identityListener "name")) (has "identity" $listener.planes) -}}
          {{- $_ := set $identityListener "name" $listener.name -}}
          {{- $_ := set $identityListener "planes" $listener.planes -}}
        {{- end -}}
      {{- end -}}
      {{- if has "admin" (default (list) (get $identityListener "planes")) -}}
        {{- fail "traefik.adminHost on a separate host requires the admin plane outside the identity listener: /admin and the Console path would stay reachable on the public identity host" -}}
      {{- end -}}
      {{- range $host := .Values.traefik.apiHosts -}}
        {{- if eq (lower $host) $adminHost -}}
          {{- fail "traefik.adminHost must be distinct from traefik.apiHosts" -}}
        {{- end -}}
      {{- end -}}
      {{- range $host := .Values.traefik.internalIamHosts -}}
        {{- if eq (trimSuffix "." (lower $host)) (trimSuffix "." $adminHost) -}}
          {{- fail "traefik.adminHost must be distinct from traefik.internalIamHosts" -}}
        {{- end -}}
      {{- end -}}
      {{- if not .Values.traefik.adminEntryPoint -}}
        {{- if not .Values.traefik.adminAllowList.enabled -}}
          {{- fail "traefik.adminHost on the public entrypoints requires traefik.adminAllowList.enabled=true, or set traefik.adminEntryPoint for an internal entrypoint" -}}
        {{- end -}}
      {{- end -}}
    {{- end -}}
  {{- end -}}
{{- else -}}
  {{- if .Values.traefik.adminEntryPoint -}}
    {{- fail "traefik.adminEntryPoint requires declared listeners: the admin plane needs its own port" -}}
  {{- end -}}
  {{- if .Values.traefik.adminHost -}}
    {{- fail "traefik.adminHost requires declared listeners: the admin plane needs its own port" -}}
  {{- end -}}
{{- end -}}

{{- if and .Values.runtimeConfig.create (not (empty .Values.runtimeConfig.existingConfigMap)) -}}
  {{- fail "runtimeConfig.create and runtimeConfig.existingConfigMap are mutually exclusive" -}}
{{- end -}}
{{- if and (not .Values.runtimeConfig.create) (empty .Values.runtimeConfig.existingConfigMap) -}}
  {{- fail "set runtimeConfig.create=true or provide runtimeConfig.existingConfigMap" -}}
{{- end -}}

{{- if and .Values.runtimeSecret.create (not (empty .Values.runtimeSecret.existingSecret)) -}}
  {{- fail "runtimeSecret.create and runtimeSecret.existingSecret are mutually exclusive" -}}
{{- end -}}

{{- $runtimeData := default (dict) .Values.runtimeConfig.data -}}
{{- $managed := dict "POD_NAME" "Deployment pod identity" "POD_NAMESPACE" "Deployment pod identity" "OTEL_RESOURCE_ATTRIBUTES" "Deployment pod identity" -}}
{{- if .Values.issuer -}}
  {{- $_ := set $managed "JWT_ISSUER" "issuer" -}}
{{- end -}}
{{- if and .Values.traefik.enabled .Values.traefik.adminHost -}}
  {{- $_ := set $managed "CONSOLE_PUBLIC_URL" "traefik.adminHost" -}}
{{- end -}}
{{- $_ := set $managed "CONSOLE_OAUTH_CLIENT_ID" "bootstrap.oauthClientId" -}}
{{- if .Values.bootstrap.oauthRedirectUri -}}
  {{- $_ := set $managed "CONSOLE_OAUTH_REDIRECT_URI" "bootstrap.oauthRedirectUri" -}}
{{- end -}}
{{- if eq $mode "edge" -}}
  {{- $_ := set $managed "DATA_PATH" "persistence.mountPath" -}}
{{- end -}}
{{- if .Values.migrations.job.enabled -}}
  {{- if eq $mode "edge" -}}
    {{- fail "migrations.job.enabled is cluster-only: edge runs SQLite migrations on startup" -}}
  {{- end -}}
  {{- if hasKey (default (dict) .Values.runtimeSecret.stringData) "DB_MIGRATE_ON_START" -}}
    {{- fail "runtimeSecret.stringData.DB_MIGRATE_ON_START is chart-managed; set migrations.job.enabled instead" -}}
  {{- end -}}
  {{- $_ := set $managed "DB_MIGRATE_ON_START" "migrations.job.enabled" -}}
{{- end -}}
{{- if .Values.traefik.rateLimit.enabled -}}
  {{- if not .Values.traefik.enabled -}}
    {{- fail "traefik.rateLimit.enabled=true requires traefik.enabled=true" -}}
  {{- end -}}
  {{- range $key := list "average" "burst" -}}
    {{- $value := index $.Values.traefik.rateLimit $key -}}
    {{- if or (not (or (kindIs "float64" $value) (kindIs "int64" $value) (kindIs "int" $value))) (not (regexMatch "^[1-9][0-9]*$" (toString $value))) -}}
      {{- fail (printf "traefik.rateLimit.%s must be an integer > 0 when enabled" $key) -}}
    {{- end -}}
  {{- end -}}
{{- end -}}
{{- if .Values.traefik.enabled -}}
  {{- $idle := int .Values.traefik.serversTransport.idleConnTimeout -}}
  {{- if or (lt $idle 1) (gt $idle 9) -}}
    {{- fail "traefik.serversTransport.idleConnTimeout must be 1 to 9 seconds: Stargate closes a connection idle for 10 seconds" -}}
  {{- end -}}
{{- end -}}
{{- if .Values.traefik.adminAllowList.enabled -}}
  {{- if not .Values.traefik.enabled -}}
    {{- fail "traefik.adminAllowList.enabled=true requires traefik.enabled=true" -}}
  {{- end -}}
  {{- if empty .Values.traefik.adminAllowList.sourceRange -}}
    {{- fail "traefik.adminAllowList.enabled=true requires a nonempty sourceRange" -}}
  {{- end -}}
{{- end -}}
{{- if and .Values.traefik.internalIamHosts (not .Values.traefik.enabled) -}}
  {{- fail "traefik.internalIamHosts requires traefik.enabled=true" -}}
{{- end -}}
{{- if .Values.traefik.enabled -}}
  {{- if .Values.ingress.enabled -}}
    {{- fail "traefik.enabled and ingress.enabled are mutually exclusive" -}}
  {{- end -}}
  {{- $identity := required "traefik.enabled=true requires traefik.identityHost" .Values.traefik.identityHost -}}
  {{- $hosts := list (lower $identity) -}}
  {{- range $host := .Values.traefik.apiHosts -}}
    {{- if has (lower $host) $hosts -}}
      {{- fail "traefik.identityHost and traefik.apiHosts must contain distinct hostnames (case-insensitive)" -}}
    {{- end -}}
    {{- $hosts = append $hosts (lower $host) -}}
  {{- end -}}
  {{- $iamConflicts := list -}}
  {{- range $host := $hosts -}}
    {{- $iamConflicts = append $iamConflicts (trimSuffix "." (lower $host)) -}}
  {{- end -}}
  {{- range $host := .Values.traefik.internalIamHosts -}}
    {{- $canonical := trimSuffix "." (lower $host) -}}
    {{- if has $canonical $iamConflicts -}}
      {{- fail "traefik.internalIamHosts must be distinct from each other, identityHost, and apiHosts (case-insensitive, ignoring a trailing dot)" -}}
    {{- end -}}
    {{- $iamConflicts = append $iamConflicts $canonical -}}
  {{- end -}}
  {{- if and .Values.traefik.tls.secretName .Values.traefik.tls.certResolver -}}
    {{- fail "set only one of traefik.tls.secretName and traefik.tls.certResolver" -}}
  {{- end -}}
  {{- $_ := set $managed "IAM_HOSTS" "traefik.identityHost and traefik.internalIamHosts" -}}
{{- end -}}
{{- if .Values.trustedProxies -}}
  {{- $_ := set $managed "TRUSTED_PROXIES" "trustedProxies" -}}
{{- end -}}
{{- if .Values.internalContext.enabled -}}
  {{- range $key := list "existingSecret" "mountPath" "issuer" "kid" -}}
    {{- if empty (get $.Values.internalContext $key) -}}
      {{- fail (printf "internalContext.enabled=true requires internalContext.%s" $key) -}}
    {{- end -}}
  {{- end -}}
  {{- $_ := set $managed "INTERNAL_CONTEXT_PRIVATE_KEY_PATH" "internalContext.mountPath" -}}
  {{- $_ := set $managed "INTERNAL_CONTEXT_JWKS_PATH" "internalContext.mountPath" -}}
  {{- $_ := set $managed "INTERNAL_CONTEXT_ISSUER" "internalContext.issuer" -}}
  {{- $_ := set $managed "INTERNAL_CONTEXT_KID" "internalContext.kid" -}}
{{- end -}}
{{- range $key, $setting := $managed -}}
  {{- if hasKey $runtimeData $key -}}
    {{- fail (printf "runtimeConfig.data.%s is chart-managed; set %s instead" $key $setting) -}}
  {{- end -}}
  {{- range $env := $.Values.extraEnv -}}
    {{- if eq (get $env "name") $key -}}
      {{- fail (printf "extraEnv.%s is chart-managed; set %s instead" $key $setting) -}}
    {{- end -}}
  {{- end -}}
{{- end -}}
{{- if $listeners -}}
  {{- range $key := list "LISTENERS" "PORT" "TLS_ENABLED" "MAX_CONNECTIONS" "TRUSTED_PROXIES" "IPV6_PREFIX" -}}
    {{- if hasKey $runtimeData $key -}}
      {{- fail (printf "runtimeConfig.data.%s is chart-managed with listeners; set listeners instead" $key) -}}
    {{- end -}}
    {{- range $env := $.Values.extraEnv -}}
      {{- if eq (get $env "name") $key -}}
        {{- fail (printf "extraEnv.%s is chart-managed with listeners; set listeners instead" $key) -}}
      {{- end -}}
    {{- end -}}
  {{- end -}}
  {{- range $key, $_ := $runtimeData -}}
    {{- if hasPrefix "LISTENER_" $key -}}
      {{- fail (printf "runtimeConfig.data.%s is chart-managed with listeners" $key) -}}
    {{- end -}}
  {{- end -}}
  {{- range $env := $.Values.extraEnv -}}
    {{- if hasPrefix "LISTENER_" (toString (get $env "name")) -}}
      {{- fail "extraEnv must not set LISTENER_* variables; set listeners instead" -}}
    {{- end -}}
  {{- end -}}
{{- end -}}
{{- range $key := list "STARGATE_RUNTIME_PROFILE" "PORT" "CONFIG_PATH" "CONFIG_FILENAME" -}}
  {{- if hasKey $runtimeData $key -}}
    {{- fail (printf "runtimeConfig.data.%s is chart-managed and must be removed" $key) -}}
  {{- end -}}
{{- end -}}
{{- range $key, $value := dict "JWT_KID" "jwt.activeKid" "JWT_ID_TOKEN_KID" "jwt.idTokenKid" -}}
  {{- if hasKey $runtimeData $key -}}
    {{- fail (printf "runtimeConfig.data.%s is chart-managed; set %s instead" $key $value) -}}
  {{- end -}}
{{- end -}}
{{- range $key := list "POSTGRES_PASSWORD" "REDIS_URL" "REDIS_PASSWORD" "JWT_SECRET" "EMAIL_OTP_PEPPER" "PASSWORD_PEPPER" "SMTP_PASSWORD" "GOOGLE_OAUTH_CLIENT_SECRET" "GITHUB_OAUTH_CLIENT_SECRET" -}}
  {{- if hasKey $runtimeData $key -}}
    {{- fail (printf "runtimeConfig.data.%s is sensitive; use runtimeSecret instead" $key) -}}
  {{- end -}}
{{- end -}}

{{- $jwt := .Values.jwt -}}
{{- $jwtAlgorithm := include "stargate.jwtAlgorithm" . -}}
{{- $hmac := hasPrefix "HS" $jwtAlgorithm -}}
{{- $kids := list -}}
{{- range $key := $jwt.keys -}}
  {{- if or (eq $key.kid ".") (eq $key.kid "..") -}}
    {{- fail (printf "jwt.keys: %q is not a valid kid" $key.kid) -}}
  {{- end -}}
  {{- if has $key.kid $kids -}}
    {{- fail (printf "jwt.keys: kid %q is listed twice" $key.kid) -}}
  {{- end -}}
  {{- $kids = append $kids $key.kid -}}
{{- end -}}
{{- if eq $mode "edge" -}}
  {{- if $kids -}}
    {{- fail "jwt.keys is cluster-only: edge keeps its JWT keys on the PVC (rotate them with `stargate jwt generate-key` in the pod)" -}}
  {{- end -}}
{{- else if eq $mode "cluster" -}}
  {{- if $hmac -}}
    {{- if $jwt.activeKid -}}
      {{- fail (printf "jwt.activeKid names a key pair, but JWT_ALGORITHM=%s signs with JWT_SECRET; use jwt.idTokenKid for the RS256 ID token key" $jwtAlgorithm) -}}
    {{- end -}}
    {{- if and $kids (not $jwt.idTokenKid) -}}
      {{- fail "jwt.keys is unused with an HMAC JWT_ALGORITHM unless jwt.idTokenKid names one of them" -}}
    {{- end -}}
  {{- else if and (or .Values.runtimeConfig.create $kids) (not $jwt.activeKid) -}}
    {{- fail "cluster replicas must share their JWT signing keys: set jwt.activeKid and jwt.keys (one Secret per key), or JWT_ALGORITHM=HS256 with JWT_SECRET" -}}
  {{- end -}}
  {{- range $name, $kid := dict "jwt.activeKid" $jwt.activeKid "jwt.idTokenKid" $jwt.idTokenKid -}}
    {{- if and $kid (not (has $kid $kids)) -}}
      {{- fail (printf "%s %q is not in jwt.keys" $name $kid) -}}
    {{- end -}}
  {{- end -}}
{{- end -}}

{{- if and (eq $mode "cluster") .Values.runtimeSecret.create -}}
  {{- $secretData := default (dict) .Values.runtimeSecret.stringData -}}
  {{- range $key := list "POSTGRES_ENDPOINT" "POSTGRES_DATABASE" "POSTGRES_USERNAME" "POSTGRES_PASSWORD" "REDIS_URL" -}}
    {{- $configValue := get $runtimeData $key -}}
    {{- $secretValue := get $secretData $key -}}
    {{- if and (empty $configValue) (empty $secretValue) -}}
      {{- fail (printf "cluster mode with runtimeSecret.create=true requires %s in runtimeConfig.data or runtimeSecret.stringData" $key) -}}
    {{- end -}}
  {{- end -}}
  {{- if and $hmac (empty (get $secretData "JWT_SECRET")) -}}
    {{- fail "cluster mode with an HMAC JWT algorithm requires runtimeSecret.stringData.JWT_SECRET" -}}
  {{- end -}}
{{- end -}}

{{- if and (eq $mode "edge") .Values.gatewayConfig.importOnUpgrade -}}
  {{- fail "gatewayConfig.importOnUpgrade is cluster-only: use kubectl exec in the existing edge pod to run /bin/server config import; a second pod must not mount the SQLite ReadWriteOnce PVC" -}}
{{- end -}}

{{- if and .Values.gatewayConfig.create (not (empty .Values.gatewayConfig.existingConfigMap)) -}}
  {{- fail "gatewayConfig.create and gatewayConfig.existingConfigMap are mutually exclusive" -}}
{{- end -}}
{{- if and (not .Values.gatewayConfig.create) (empty .Values.gatewayConfig.existingConfigMap) -}}
  {{- fail "set gatewayConfig.create=true or provide gatewayConfig.existingConfigMap" -}}
{{- end -}}
{{- if and .Values.gatewayConfig.create (empty .Values.gatewayConfig.config) -}}
  {{- fail "gatewayConfig.config must contain a stargate/v1 configuration" -}}
{{- end -}}
{{- if .Values.gatewayConfig.create -}}
  {{- $gatewayConfig := tpl .Values.gatewayConfig.config . | fromYaml -}}
  {{- if ne (toString (get $gatewayConfig "schema")) "stargate/v1" -}}
    {{- fail "gatewayConfig.config requires an explicit schema of stargate/v1" -}}
  {{- end -}}
{{- end -}}

{{- if .Values.bootstrap.enabled -}}
  {{- if empty .Values.bootstrap.email -}}
    {{- fail "bootstrap.enabled=true requires bootstrap.email" -}}
  {{- end -}}
  {{- if empty .Values.bootstrap.oauthRedirectUri -}}
    {{- fail "bootstrap.enabled=true requires bootstrap.oauthRedirectUri" -}}
  {{- end -}}
  {{- if empty .Values.bootstrap.existingSecret -}}
    {{- fail "bootstrap.enabled=true requires bootstrap.existingSecret" -}}
  {{- end -}}
{{- end -}}

{{- if .Values.podDisruptionBudget.enabled -}}
  {{- if and .Values.podDisruptionBudget.minAvailable .Values.podDisruptionBudget.maxUnavailable -}}
    {{- fail "podDisruptionBudget.minAvailable and maxUnavailable are mutually exclusive" -}}
  {{- end -}}
  {{- if and (not .Values.podDisruptionBudget.minAvailable) (not .Values.podDisruptionBudget.maxUnavailable) -}}
    {{- fail "podDisruptionBudget.enabled=true requires minAvailable or maxUnavailable" -}}
  {{- end -}}
{{- end -}}
{{- if and .Values.autoscaling.enabled (not .Values.autoscaling.targetCPUUtilizationPercentage) (not .Values.autoscaling.targetMemoryUtilizationPercentage) -}}
  {{- fail "autoscaling.enabled=true requires a CPU or memory utilization target" -}}
{{- end -}}
{{- if and .Values.autoscaling.enabled (gt (int .Values.autoscaling.minReplicas) (int .Values.autoscaling.maxReplicas)) -}}
  {{- fail "autoscaling.minReplicas must not exceed autoscaling.maxReplicas" -}}
{{- end -}}
{{- end -}}

{{/* Backend service for an IngressRoute; the caller selects HTTP or h2c. */}}
{{- define "stargate.ingressRouteService" -}}
- name: {{ .name }}
  port: http
  scheme: {{ .scheme }}
  passHostHeader: true
  serversTransport: {{ include "stargate.serversTransportName" .root }}
{{- end -}}

{{/* TLS of every IngressRoute: the shared Secret or resolver, else Traefik's default. */}}
{{- define "stargate.ingressRouteTls" -}}
{{- if or .Values.traefik.tls.secretName .Values.traefik.tls.certResolver }}
tls:
  {{- with .Values.traefik.tls.secretName }}
  secretName: {{ . | quote }}
  {{- end }}
  {{- with .Values.traefik.tls.certResolver }}
  certResolver: {{ . | quote }}
  {{- end }}
{{- else }}
tls: {}
{{- end }}
{{- end -}}
