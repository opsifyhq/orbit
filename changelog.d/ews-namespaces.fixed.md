- EWS SOAP envelopes declare the `t` and `m` namespaces on the Envelope, so the `FindItem`
  and other Body elements are valid XML for Exchange instead of returning HTTP 400.
