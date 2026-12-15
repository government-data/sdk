-- A database's side of an upgrade's check (sdk decision 0030): every table's
-- rows and an order-free checksum of them (the sum of each row's text's first
-- 64 bits of MD5), every sequence's last value, the extensions, how many
-- objects of each kind (extensions' members and PostgreSQL 18's NOT NULL
-- constraints left out) and a digest of the grants (MAINTAIN left out). Run
-- as the superuser with a fixed TimeZone, DateStyle, IntervalStyle,
-- extra_float_digits and bytea_output, so rows read as the same text on
-- both servers; one JSON value.
with ext as (
  select objid from pg_depend where deptype = 'e'
), rel as (
  select c.oid, c.relname, c.relkind, c.relowner, c.relacl, n.nspname
  from pg_class c join pg_namespace n on n.oid = c.relnamespace
  where n.nspname not in ('pg_catalog', 'information_schema')
    and n.nspname !~ '^pg_(toast|temp_|toast_temp_)'
    and c.oid not in (select objid from ext)
), counted as (
  select format('%I.%I', nspname, relname) as name,
    query_to_xml(format(
      'select count(*) as r, coalesce(sum((''x'' || substr(md5(s::text), 1, 16))::bit(64)::bigint::numeric), 0) as h from only %I.%I s',
      nspname, relname), false, true, '') as x
  from rel where relkind = 'r'
), acl as (
  select format('%s %I.%I %s %s %s', relkind, nspname, relname,
      coalesce(nullif(a.grantor, 0)::regrole::text, 'PUBLIC'),
      coalesce(nullif(a.grantee, 0)::regrole::text, 'PUBLIC'),
      a.privilege_type || case when a.is_grantable then '*' else '' end) as item
  from rel, aclexplode(coalesce(relacl, acldefault((case relkind when 'S' then 's' else 'r' end)::"char", relowner))) a
  where a.privilege_type <> 'MAINTAIN'
  union all
  select format('n %I %s %s %s', n.nspname,
      coalesce(nullif(a.grantor, 0)::regrole::text, 'PUBLIC'),
      coalesce(nullif(a.grantee, 0)::regrole::text, 'PUBLIC'),
      a.privilege_type || case when a.is_grantable then '*' else '' end)
  from pg_namespace n, aclexplode(coalesce(n.nspacl, acldefault('n'::"char", n.nspowner))) a
  where n.nspname not in ('pg_catalog', 'information_schema') and n.nspname !~ '^pg_(toast|temp_|toast_temp_)'
)
select json_build_object(
  'tables', coalesce((select json_object_agg(name, json_build_array(
      (xpath('/row/r/text()', x))[1]::text, (xpath('/row/h/text()', x))[1]::text)) from counted), '{}'),
  'sequences', coalesce((select json_object_agg(format('%I.%I', schemaname, sequencename), coalesce(last_value::text, ''))
      from pg_sequences where schemaname !~ '^pg_' and schemaname <> 'information_schema'), '{}'),
  'extensions', coalesce((select json_object_agg(extname, extversion) from pg_extension), '{}'),
  'objects', json_build_object(
      'relations', (select coalesce(json_object_agg(k, n), '{}') from (select relkind::text as k, count(*) as n from rel group by relkind) r),
      'functions', (select count(*) from pg_proc p join pg_namespace n on n.oid = p.pronamespace
          where n.nspname not in ('pg_catalog', 'information_schema') and p.oid not in (select objid from ext)),
      'constraints', (select count(*) from pg_constraint c join pg_namespace n on n.oid = c.connamespace
          where n.nspname not in ('pg_catalog', 'information_schema') and c.contype <> 'n'),
      'triggers', (select count(*) from pg_trigger where not tgisinternal),
      'policies', (select count(*) from pg_policy),
      'schemas', (select count(*) from pg_namespace n where n.nspname not in ('pg_catalog', 'information_schema')
          and n.nspname !~ '^pg_(toast|temp_|toast_temp_)'),
      'types', (select count(*) from pg_type t join pg_namespace n on n.oid = t.typnamespace
          where n.nspname not in ('pg_catalog', 'information_schema') and t.typtype in ('d', 'e')
          and t.oid not in (select objid from ext)),
      'large_objects', (select count(*) from pg_largeobject_metadata),
      'default_acls', (select count(*) from pg_default_acl)),
  'acl', (select md5(coalesce(string_agg(item, E'\n' order by item), '')) from acl)
)::text;
