"""Upgrade an explicitly owned full-chain schema with the actual tenant master."""
import argparse
import hashlib
import json
from pathlib import Path
import re
import subprocess
import uuid
from owned_controls_fixture import ControlsFixture

extra_migrations = {
    '0153': 'changelog/migrations/0153_fnf_statement/fnf_statement.xml',
    '0154': 'changelog/migrations/0154_leave_policy_history_release/leave_policy_history_release.xml',
    '0155': 'changelog/migrations/0155_organization_payable_actor/organization_payable_actor.xml',
}
parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument('receipt')
parser.add_argument('--include', action='append', choices=tuple(extra_migrations), default=[])
args = parser.parse_args()
receipt_path = Path(args.receipt).resolve(strict=True)
receipt = json.loads(receipt_path.read_text(encoding='utf-8'))
domain = receipt['domain']
assert domain in ('leave', 'payroll', 'migration')
fixture = ControlsFixture(receipt['sourceManifest'], domain)
manifest = json.loads(Path(receipt['sourceManifest']).read_text(encoding='utf-8-sig'))
directory = Path(receipt['directory']).resolve(strict=True)
assert receipt['kind'] == 'owned-controls-fullchain-v1'
assert directory.parent == Path(manifest['root']).resolve() and receipt_path.parent == directory
assert receipt['database'] == manifest['databases'][domain]
schema, tenant = receipt['schema'], receipt['tenant']
prefix = 'financial_chain' if domain == 'payroll' else 'controls_chain'
assert re.fullmatch(prefix + r'_[0-9]{10,25}', schema)
assert str(uuid.UUID(tenant)) == tenant
assert fixture.success(f"SELECT tenant_id::text FROM {schema}.tenant_email_settings") == tenant
run_id = uuid.uuid4().hex
properties = directory / f'upgrade-{run_id}.properties'
root = fixture.workspace / 'hrms-database'
changelog = 'changelog/tenant.changelog-master.xml'
if args.include:
    master = (root / changelog).read_text(encoding='utf-8')
    paths = [changelog] + [extra_migrations[key] for key in sorted(set(args.include))
                           if extra_migrations[key].removeprefix('changelog/') not in master]
    for path in paths:
        assert (root / path).is_file()
    wrapper = directory / f'upgrade-{run_id}.xml'
    wrapper.write_text('<databaseChangeLog xmlns="http://www.liquibase.org/xml/ns/dbchangelog" '
                       'xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" '
                       'xsi:schemaLocation="http://www.liquibase.org/xml/ns/dbchangelog '
                       'http://www.liquibase.org/xml/ns/dbchangelog/dbchangelog-4.27.xsd">\n'
                       + '\n'.join(f'<include file="{path}" relativeToChangelogFile="false"/>' for path in paths)
                       + '\n</databaseChangeLog>\n', encoding='utf-8')
    changelog = wrapper.relative_to(fixture.workspace).as_posix()
properties.write_text('\n'.join([
    f'changeLogFile={changelog}',
    f'url=jdbc:postgresql://127.0.0.1:{manifest["port"]}/{receipt["database"]}?sslmode=disable',
    'username=controls_fixture', 'password=', 'driver=org.postgresql.Driver',
    f'defaultSchemaName={schema}', 'liquibase.hub.mode=off', 'logLevel=warning',
]), encoding='utf-8')
home = root / 'node_modules/liquibase/dist/liquibase'
java = root / 'vendor/jre/jdk-17.0.20+8-jre/bin/java.exe'
assert java.is_file() and (home / 'internal/lib/liquibase-core.jar').is_file()
result = subprocess.run([str(java), '-Xms32m', '-Xmx256m', f'-Dliquibase.home={home}', '-jar', str(home / 'internal/lib/liquibase-core.jar'),
    f'--defaults-file={properties}', f'--search-path={fixture.workspace},{root}', 'update', f'-Dschema={schema}', f'-DcompanyTenantId={tenant}'],
    cwd=fixture.workspace, capture_output=True, text=True, encoding='utf-8', errors='replace', check=False)
(directory / f'upgrade-{run_id}.log').write_text(result.stdout + result.stderr, encoding='utf-8')
if result.returncode:
    print((result.stdout + result.stderr)[-9000:])
    raise RuntimeError('Actual owned Liquibase upgrade failed; evidence retained')
updated = dict(receipt)
updated.update(tenantReceipts=int(fixture.success(f'SELECT count(*) FROM {schema}.databasechangelog')),
               migrationReceiptSha256=fixture.migration_receipt_digest(schema),
               sourceReceiptSha256=hashlib.sha256(receipt_path.read_bytes()).hexdigest(),
               includedMigrations=sorted(set(args.include)))
updated_path = directory / f'upgrade-{run_id}-receipt.json'
updated_path.write_text(json.dumps(updated, indent=2), encoding='utf-8')
print('Actual owned tenant upgrade: exit 0; receipt:', updated_path)
print('Receipt count:', updated['tenantReceipts'], 'digest:', updated['migrationReceiptSha256'])
