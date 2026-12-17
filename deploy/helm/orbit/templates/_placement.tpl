{{- define "orbit.placement" -}}
{{- $fields := pick .Values "nodeSelector" "affinity" "tolerations" "topologySpreadConstraints" -}}
{{- range $name, $value := $fields }}
{{- if $value }}
{{- if $.Values.launcher.enabled }}
{{- fail (printf "%s cannot be enforced on generated Jobs. Set launcher.enabled=false and use fixed workers for mandatory placement" $name) }}
{{- end }}
{{ $name }}:
  {{- toYaml $value | nindent 2 }}
{{- end }}
{{- end }}
{{- end }}
