"""Initialize one fresh schema for owned local probation service integration tests."""
import json
from pathlib import Path
import subprocess
import sys
import xml.etree.ElementTree as ET

workspace = Path(__file__).resolve().parents[2]
assert len(sys.argv) == 2, 'Provide the exact fresh owned fixture manifest'
path = Path(sys.argv[1]).resolve(strict=True)
manifest = json.loads(path.read_text(encoding='utf-8-sig'))
root = Path(manifest['root']).resolve()
assert manifest['kind'] == 'owned-local-controls-fixture-v1'
assert len(manifest['fixtureId']) == 32 and all(c in '0123456789abcdef' for c in manifest['fixtureId'])
assert root.parent == workspace / '.codex-tmp' and path.parent.resolve() == root
assert root.name == 'controls-fixture-' + manifest['fixtureId']
assert Path(manifest['data']).resolve(strict=True) == (root / 'data').resolve(strict=True)
assert manifest['host'] == '127.0.0.1' and manifest['user'] == 'controls_fixture'
assert manifest['databases']['migration'] == 'hrms_controls_migration_' + manifest['fixtureId'][:12]
assert 1 <= int(manifest['port']) <= 65535
command = [r'C:\Program Files\PostgreSQL\17\bin\psql.exe','-h',manifest['host'],'-p',str(manifest['port']),'-U',manifest['user'],'-d',manifest['databases']['migration'],'-X','-v','ON_ERROR_STOP=1','-At']
def sql(source):
    result=subprocess.run(command,input=source,text=True,capture_output=True)
    if result.returncode: raise RuntimeError(result.stderr.strip())
    return result.stdout.strip()
assert sql("SELECT current_database()||'|'||current_user||'|'||inet_server_port()") == f'{manifest["databases"]["migration"]}|{manifest["user"]}|{manifest["port"]}'
assert Path(sql('SHOW data_directory')).resolve(strict=True) == Path(manifest['data']).resolve(strict=True)
schema='probation_service_' + manifest['fixtureId'][:12] + '_k'
assert sql(f"SELECT count(*) FROM pg_namespace WHERE nspname='{schema}'") == '0', 'schema already exists'
ddl=f'''CREATE SCHEMA "{schema}"; SET search_path TO "{schema}",public;
CREATE TABLE employee(id uuid PRIMARY KEY,tenant_id uuid NOT NULL,user_id uuid,department_id uuid,reporting_manager_id uuid,
 status text NOT NULL,date_of_joining date NOT NULL,probation_end_date date,confirmation_date date,confirmation_provenance text NOT NULL DEFAULT 'UNKNOWN',
 probation_classification text NOT NULL DEFAULT 'UNKNOWN',probation_revision integer NOT NULL DEFAULT 0,is_deleted boolean NOT NULL DEFAULT false,updated_at timestamptz DEFAULT now(),UNIQUE(tenant_id,id));
CREATE TABLE "user"(id uuid PRIMARY KEY,tenant_id uuid NOT NULL,is_active boolean NOT NULL DEFAULT true,is_deleted boolean NOT NULL DEFAULT false);
CREATE TABLE role(id uuid PRIMARY KEY,tenant_id uuid NOT NULL,is_deleted boolean NOT NULL DEFAULT false);
CREATE TABLE user_role(user_id uuid,role_id uuid);
CREATE TABLE permission(id uuid PRIMARY KEY,resource text,action text);
CREATE TABLE role_permission(role_id uuid,permission_id uuid);
CREATE TABLE permission_scope(tenant_id uuid,role_id uuid,resource text,action text,scope_type text);
CREATE TABLE department(id uuid PRIMARY KEY,tenant_id uuid NOT NULL,head_employee_id uuid,is_deleted boolean NOT NULL DEFAULT false);
CREATE TABLE workflow(id uuid PRIMARY KEY,tenant_id uuid NOT NULL,entity_type text NOT NULL,is_active boolean NOT NULL);
CREATE TABLE workflow_step(id uuid PRIMARY KEY,tenant_id uuid NOT NULL,workflow_id uuid NOT NULL,sequence_order integer NOT NULL,approver_permission text,approver_type text,can_skip boolean NOT NULL);
CREATE TABLE workflow_instance(id uuid PRIMARY KEY,tenant_id uuid NOT NULL,workflow_id uuid,entity_type text,entity_id uuid,status text,current_step_id uuid,completed_at timestamptz,created_at timestamptz,updated_at timestamptz);
CREATE TABLE workflow_action(id uuid PRIMARY KEY,tenant_id uuid,instance_id uuid,workflow_step_id uuid,performed_by uuid,action text,remarks text,acted_at timestamptz,created_at timestamptz,updated_at timestamptz);
CREATE TABLE employee_probation_audit(id uuid PRIMARY KEY,tenant_id uuid,employee_id uuid,revision int,action text,old_date date,new_date date,old_provenance text,old_classification text,reason text,actor_user_id uuid);
CREATE TABLE notification(id uuid PRIMARY KEY,tenant_id uuid,user_id uuid,type text,title text,message text,action_url text,is_read boolean,created_at timestamptz,updated_at timestamptz);
'''
ns='{http://www.liquibase.org/xml/ns/dbchangelog}'
migration=workspace/'hrms-database/changelog/migrations/0146_probation_confirmation_workflow/probation_confirmation_workflow.xml'
ddl+='\n'.join(node.text for node in ET.parse(migration).getroot().findall(ns+'changeSet/'+ns+'sql')).replace('${schema}',schema)
sql('BEGIN;\n'+ddl+'\nCOMMIT;')
print('Prepared owned probation service schema:',schema)
