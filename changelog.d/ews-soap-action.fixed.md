- EWS folder requests no longer add a `<Mailbox>` element for delegate access; the target
  mailbox is routed with `X-AnchorMailbox`, matching working Exchange clients. Requests now
  also send the correct `SOAPAction` header.
