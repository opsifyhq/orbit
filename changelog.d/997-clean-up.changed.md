- `ORBIT_DEV_ORG_SLUG` and `ORBIT_DEV_ORG_NAME` are gone. They were read and never used. The
  first organization is named by `ORBIT_DEFAULT_ORG_SLUG` and `ORBIT_DEFAULT_ORG_NAME`
  (#997).
- Mail outputs log a CA bundle file that cannot be read, as every other outbound connection
  does (#997).
- The API reference says that an empty capability list of a connection grants nothing (#997).
