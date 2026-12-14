- A workflow step can declare typed artifacts (`artifacts: [{ name, kind }]`),
  store them with the `store_artifact` tool and hand references to the next steps,
  which read them with `read_artifact` (#740, ADR 0029). A step reads only what the
  steps directly before it handed over, and a step that finishes without its
  declared artifacts is not routed on. **Upgrade:** bring every API replica and
  worker to this version before saving a team that declares artifacts.
