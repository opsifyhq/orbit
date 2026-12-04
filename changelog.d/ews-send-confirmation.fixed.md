- EWS `mail.send`, `mail.reply` and `mail.forward` accept a successful `CreateItem`
  response even when Exchange omits the sent item id, and read ItemId directly under
  `Items`. A successful send no longer reports "EWS did not confirm the send".
