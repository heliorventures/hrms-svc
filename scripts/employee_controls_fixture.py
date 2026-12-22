"""Legacy allocator/digest helper fixture only; current business controls require an actual fullchain receipt."""
import argparse
import json
from pathlib import Path
import re
import subprocess
import xml.etree.ElementTree as ET

parser = argparse.ArgumentParser(description=__doc__, epilog='Current employee_controls_postgres_concurrency_retry_history_and_roles uses prepare_employee_controls_owned.py and HRMS_CONTROLS_EMPLOYEE_CURRENT_RECEIPT. This legacy setup does not establish probation admission acceptance.')
parser.add_argument("--manifest", required=True)
parser.add_argument("--refresh-controls", action="store_true")
parser.add_argument("--prepare-prejoining", action="store_true", help=argparse.SUPPRESS)
args = parser.parse_args()
if args.prepare_prejoining:
    parser.error("--prepare-prejoining is retired: use the actual final-chain owned fixture and probation_admission_final_chain_owned; legacy 0080/0145 data remains historical evidence")
workspace = Path(__file__).resolve().parents[2]
manifest_path = Path(args.manifest).resolve()
manifest = json.loads(manifest_path.read_text(encoding="utf-8-sig"))
fixture_root = Path(manifest["root"]).resolve()
assert manifest["kind"] == "owned-local-controls-fixture-v1"
assert fixture_root.parent == workspace / ".codex-tmp"
assert fixture_root.name.startswith("controls-fixture-") and manifest_path.parent == fixture_root
assert manifest["host"] == "127.0.0.1" and manifest["user"] == "controls_fixture"
assert manifest["databases"]["employee"] == "hrms_controls_employee_" + manifest["fixtureId"][:12]
psql = Path("C:/Program Files/PostgreSQL/17/bin/psql.exe")
command = [str(psql), "-h", manifest["host"], "-p", str(manifest["port"]), "-U", manifest["user"], "-d", manifest["databases"]["employee"], "-X", "-v", "ON_ERROR_STOP=1"]

def sql(source):
    result = subprocess.run(command + ["-At"], input=source, text=True, capture_output=True, check=True)
    return result.stdout.strip()

target = sql("SELECT current_database()||'|'||current_user||'|'||inet_server_port()")
assert target == f'{manifest["databases"]["employee"]}|{manifest["user"]}|{manifest["port"]}'
assert Path(sql("SELECT current_setting('data_directory')")).resolve() == Path(manifest['data']).resolve()
ns = "{http://www.liquibase.org/xml/ns/dbchangelog}"
migration = workspace / "hrms-database/changelog/migrations/0145_employee_codes_roles/employee_codes_roles.xml"
if args.refresh_controls:
    actual = "\n".join(node.text for node in ET.parse(migration).getroot().findall(ns + "changeSet/" + ns + "sql")).replace("${schema}", "public")
    functions = re.findall(r'CREATE FUNCTION "public"\.(?:guard_employee_identifier|guard_system_role_identity)\(\) RETURNS trigger[\s\S]*?END \$fn\$;', actual)
    assert len(functions) == 2
    index = re.search(r'CREATE UNIQUE INDEX uq_employee_normalized_code[^;]+;', actual).group(0)
    commands = ["BEGIN;", "DROP INDEX public.uq_employee_normalized_code;", index]
    commands += [source.replace("CREATE FUNCTION", "CREATE OR REPLACE FUNCTION", 1) for source in functions]
    for trigger, table in [("trg_employee_identifier_delete", "employee"), ("trg_role_identity_delete", "role")]:
        commands.append(f'DROP TRIGGER IF EXISTS {trigger} ON public.{table};')
        commands.append(re.search(r"CREATE TRIGGER " + trigger + r"[^;]+;", actual).group(0))
    commands.append("COMMIT;")
    sql("\n".join(commands))
    print("Refreshed only actual0145 normalization/storage guards in owned employee fixture:", target)
    raise SystemExit(0)
assert sql("SELECT count(*) FROM information_schema.tables WHERE table_schema='public'") == "0", "fixture already initialized; do not overwrite existing data"
entities = workspace / "hrms-svc/crates/kabipay-db-entities/src"
types = {"Uuid": ("uuid", "gen_random_uuid()"), "String": ("text", "''"), "bool": ("boolean", "false"), "NaiveDate": ("date", "current_date"), "DateTimeUtc": ("timestamptz", "now()"), "i32": ("int", "0"), "i64": ("bigint", "0"), "i16": ("smallint", "0")}

def table_from_model(table, source):
    fields = re.search(r"pub struct Model\s*\{([\s\S]*?)\n\s*\}", source).group(1)
    columns = []
    for name, rust_type in re.findall(r"pub (\w+): ([^,]+),", fields):
        optional = rust_type.startswith("Option<")
        base = rust_type[7:-1] if optional else rust_type
        pgtype, default = types[base]
        columns.append(f'"{name}" {pgtype}' + ("" if optional else f" NOT NULL DEFAULT {default}") + (" PRIMARY KEY" if name == "id" else ""))
    return f'CREATE TABLE {table} (' + ",".join(columns) + ");"

ddl = ["CREATE SCHEMA kabipay_ops;"]
for name in ["tenant", "module", "tenant_subscription", "feature_flag"]:
    ddl.append(table_from_model("kabipay_ops." + name, (entities / "ops" / (name + ".rs")).read_text(encoding="utf-8")))
ddl.append("CREATE TABLE kabipay_ops.module_dependency(module_id uuid,depends_on_module_id uuid);")
rbac = (entities / "tenant/d0005_auth_rbac.rs").read_text(encoding="utf-8")
employee = (entities / "tenant/d0007_employee_core.rs").read_text(encoding="utf-8")
for name in ["user", "role", "permission", "role_permission", "permission_scope", "user_role", "user_session"]:
    section = re.search(r"pub mod " + name + r"\s*\{([\s\S]*?)(?=\npub mod |\Z)", rbac).group(1)
    ddl.append(table_from_model('"' + name + '"', section))
ddl.append(table_from_model("employee", employee))
ddl.extend([
 "ALTER TABLE permission ADD UNIQUE(resource,action,module_id);",
 "ALTER TABLE role ADD CONSTRAINT uq_role_tenant_name UNIQUE(tenant_id,name);",
 "ALTER TABLE role_permission ADD PRIMARY KEY(role_id,permission_id);",
 "ALTER TABLE user_role ADD PRIMARY KEY(user_id,role_id);",
 "ALTER TABLE permission_scope ADD UNIQUE(role_id,resource,action);",
 "INSERT INTO kabipay_ops.module(id,code,name,is_active,is_core) VALUES('00000000-0000-0000-0000-000000000001','EMPLOYEE','Employee',true,true),('00000000-0000-0000-0000-000000000002','PAYROLL','Payroll',true,false);",
])
for tenant_num in [101, 102]:
    tenant = f"00000000-0000-0000-0000-{tenant_num:012d}"
    actor = f"00000000-0000-0000-0000-{tenant_num+100:012d}"
    role = f"00000000-0000-0000-0000-{tenant_num+200:012d}"
    ddl.extend([
      f"INSERT INTO kabipay_ops.tenant(id,name,status,timezone,currency) VALUES('{tenant}','Fixture','ACTIVE','Asia/Kolkata','INR');",
      f"""INSERT INTO "user"(id,tenant_id,username,is_active) VALUES('{actor}','{tenant}','admin-{tenant_num}',true);""",
      f"INSERT INTO role(id,tenant_id,name,is_system_role) VALUES('{role}','{tenant}','ADMIN',true);",
      f"INSERT INTO user_role(user_id,role_id) VALUES('{actor}','{role}');",
    ])
ddl.append("INSERT INTO permission(id,resource,action,module_id) SELECT gen_random_uuid(),resource,action,'00000000-0000-0000-0000-000000000001' FROM (VALUES('role','manage'),('employee','manage'),('employee','write'),('employee','read')) AS p(resource,action);")
ddl.append("INSERT INTO role_permission(role_id,permission_id) SELECT r.id,p.id FROM role r CROSS JOIN permission p;")
ddl.append("INSERT INTO permission_scope(tenant_id,role_id,resource,action,scope_type) SELECT r.tenant_id,r.id,p.resource,p.action,'ALL' FROM role r CROSS JOIN permission p;")
ddl.append("INSERT INTO employee(tenant_id,employee_code,first_name,last_name,status,date_of_joining,is_deleted) VALUES('00000000-0000-0000-0000-000000000101','EMP0009','Historical','Employee','ACTIVE','2026-01-01',true);")
sql("\n".join(ddl))
for change in ET.parse(migration).getroot().findall(ns + "changeSet"):
    for check in change.findall(ns + "preConditions/" + ns + "sqlCheck"):
        assert sql(check.text.replace("${schema}", "public")) == check.attrib["expectedResult"]
    for command_node in change.findall(ns + "sql"):
        sql(command_node.text.replace("${schema}", "public"))
print("Prepared owned employee fixture and applied migration0145:", target)
