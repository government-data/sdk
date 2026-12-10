-- The cluster's side of an upgrade's check (sdk decision 0030): roles (but
-- the predefined pg_*, which majors add), memberships, databases with their
-- owner, encoding, locale and grants (MAINTAIN left out: PostgreSQL 17 added
-- it), per-database settings, and template1's locale for the new cluster's
-- initdb. Run as the superuser in the `postgres` database; one JSON value.
select json_build_object(
  'roles', coalesce((select json_object_agg(rolname, json_build_array(rolsuper, rolinherit,
      rolcreaterole, rolcreatedb, rolcanlogin, rolreplication, rolbypassrls, rolconnlimit,
      md5(coalesce(rolpassword, '')), rolvaliduntil))
    from pg_authid where rolname !~ '^pg_'), '{}'),
  'members', coalesce((select json_agg(m order by m) from (select format('%s %s %s',
      roleid::regrole, member::regrole, admin_option) as m
    from pg_auth_members where member::regrole::text !~ '^pg_') ms), '[]'),
  'databases', coalesce((select json_object_agg(datname, json_build_array(pg_get_userbyid(datdba),
      pg_encoding_to_char(encoding), datcollate, datctype, datconnlimit, datallowconn,
      (select coalesce(string_agg(i, ',' order by i), '') from (select format('%s %s %s',
          coalesce(nullif(a.grantor, 0)::regrole::text, 'PUBLIC'),
          coalesce(nullif(a.grantee, 0)::regrole::text, 'PUBLIC'), a.privilege_type) as i
        from aclexplode(coalesce(datacl, acldefault('d'::"char", datdba))) a) items)))
    from pg_database where datname <> 'template0'), '{}'),
  'settings', coalesce((select json_agg(x order by x) from (select format('%s %s %s',
      coalesce(d.datname, '*'), coalesce(r.rolname, '*'), s.setconfig) as x
    from pg_db_role_setting s left join pg_database d on d.oid = s.setdatabase
    left join pg_roles r on r.oid = s.setrole) xs), '[]'),
  'template1', (select to_jsonb(d) - 'datacl' - 'oid' - 'datfrozenxid' - 'datminmxid' - 'datcollversion'
      || jsonb_build_object('encoding_name', pg_encoding_to_char(d.encoding))
    from pg_database d where datname = 'template1')
)::text;
