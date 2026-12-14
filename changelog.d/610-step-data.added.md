- A workflow step can hand one small typed object to the next step (#610). Declare
  its shape on the step as `outputSchema` (a closed subset of JSON Schema, checked
  when the team is saved); the step reports the object with its outcome through
  `report_outcome`, ORBIT checks it and stores it with the label or not at all, and
  the next step receives it as `previousData`. A step that finishes without its
  object is not routed on: it fails, or waits for a person where no line handles
  its failure. Set through the API: the web editor keeps the schema and has no
  field for it yet. Migration `0108` adds `team_steps.reported_data`. Upgrade every
  API replica before saving a team with `outputSchema`: an older replica that
  advances the run does not know the field and would start the next step without
  the data. See ADR 0027.
