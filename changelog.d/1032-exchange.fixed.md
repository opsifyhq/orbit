- Exchange: a search for unread or recent mail and a mail with attachments now use the XML
  that the Exchange schema asks for. An error shows the reason Exchange gave. Meeting mails
  are found, and `mail.get` lists attached Outlook items with `kind: "item"`; a forward
  refuses them instead of leaving them out. Control characters in a text no longer make the
  request invalid.
- Exchange: the folder name `archive` is refused with the reason, because Exchange has no
  well-known folder of that name. **Upgrade:** a connection with `archive` in
  `allowedFolders` fails its test; use the EWS folder id of the archive folder instead.
