"""Exercise the exact catalogue migration in an isolated owned synthetic schema."""
import argparse
import json
from pathlib import Path
import xml.etree.ElementTree as ET

from owned_controls_fixture import ControlsFixture

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument('source_receipt')
parser.add_argument('--without-migration', action='store_true')
args = parser.parse_args()
path = Path(args.source_receipt).resolve(strict=True)
source = json.loads(path.read_text(encoding='utf-8-sig'))
assert source['kind'] == 'owned-controls-fullchain-v1' and source['domain'] == 'leave'
fixture = ControlsFixture(source['sourceManifest'], 'leave')
manifest = json.loads(Path(source['sourceManifest']).read_text(encoding='utf-8-sig'))
assert path.parent.parent == Path(manifest['root']).resolve()
assert source['database'] == manifest['databases']['leave']
assert source['schema'] == 'controls_chain_1797468273946077900'
schema = fixture.schema('probation_catalogue')
for table in ('permission', 'role_permission', 'permission_scope'):
    fixture.success(f'CREATE TABLE {schema}.{table} (LIKE {source["schema"]}.{table} INCLUDING ALL)')
body = ''
if not args.without_migration:
    migration = fixture.workspace / 'hrms-database/changelog/migrations/0156_probation_capability_catalogue/probation_capability_catalogue.xml'
    xml = ET.parse(migration)
    namespace = {'l': 'http://www.liquibase.org/xml/ns/dbchangelog'}
    changes = xml.getroot().findall('l:changeSet', namespace)
    assert len(changes) == 1
    statements = changes[0].findall('l:sql', namespace)
    assert len(statements) == 1
    body = statements[0].text.replace('${schema}', schema)
    fixture.success('BEGIN;\n' + body + '\n' + body + '\nCOMMIT;')
keys = "'probation_manage','probation_hod','probation_hr','probation_waive'"
assert fixture.success(f"SELECT count(*)=4 AND bool_and(m.code='EMPLOYEE') FROM {schema}.permission p JOIN kabipay_ops.module m ON m.id=p.module_id WHERE p.resource='employee' AND p.action IN ({keys})") == 't', 'all four exact probation capabilities must be discoverable in the EMPLOYEE catalogue'
assert fixture.success(f'SELECT (SELECT count(*) FROM {schema}.role_permission)=0 AND (SELECT count(*) FROM {schema}.permission_scope)=0') == 't'
wrong_owner = fixture.execute(f"BEGIN;UPDATE {schema}.permission SET module_id=(SELECT id FROM kabipay_ops.module WHERE code='ATTENDANCE') WHERE action='probation_hod';\n" + body + '\nCOMMIT;')
assert wrong_owner.returncode != 0 and 'must belong to canonical EMPLOYEE module' in wrong_owner.stderr
assert fixture.success(f"SELECT count(*)=4 AND bool_and(m.code='EMPLOYEE') FROM {schema}.permission p JOIN kabipay_ops.module m ON m.id=p.module_id") == 't'
print(json.dumps(dict(kind='owned-probation-catalogue-check-v1', sourceReceipt=str(path), schema=schema,
                      discoverable=4, roleGrants=0, scopeGrants=0, repeated=True,
                      wrongModuleRejected=True), indent=2))
