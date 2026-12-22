"""Build a real Liquibase chain only in this run's guarded synthetic database.

The fixture catalog is synthetic. No environment database URL, application
credentials, production data, ORM-created tables or extracted SQL substitute
for the actual XML, sqlFile, precondition and migration receipt execution.
"""
import json
from pathlib import Path
import subprocess
import sys
import uuid
from owned_controls_fixture import ControlsFixture

fixture = ControlsFixture(sys.argv[1], 'payroll')
manifest = json.loads(Path(sys.argv[1]).read_text(encoding='utf-8-sig'))
workspace = fixture.workspace
database_root = workspace / 'hrms-database'
directory = Path(manifest['root']) / ('financial-fullchain-' + uuid.uuid4().hex)
directory.mkdir()
java = database_root / 'vendor/jre/jdk-17.0.20+8-jre/bin/java.exe'
jar = database_root / 'node_modules/liquibase/dist/liquibase/internal/lib/liquibase-core.jar'
assert java.is_file() and jar.is_file(), 'Use the existing local Java and Liquibase; do not download tools'
prior = None
if len(sys.argv) > 2:
    prior_path = Path(sys.argv[2]).resolve(strict=True)
    prior = json.loads(prior_path.read_text(encoding='utf-8'))
    assert prior['kind'] == 'owned-controls-fullchain-v1' and prior['sourceManifest'] == str(Path(sys.argv[1]).resolve())
    assert prior_path.parent.parent == Path(manifest['root']).resolve() and prior['database'] == manifest['databases']['payroll']
    assert fixture.success('SELECT count(*)>0 FROM public.databasechangelog') == 't'
else:
    assert fixture.success("SELECT to_regclass('public.databasechangelog') IS NULL AND to_regclass('kabipay_ops.tenant') IS NULL") == 't', 'Full-chain bootstrap requires unused ops/catalog names in the owned database'


def wrapper(name, source):
    text = (database_root / source).read_text(encoding='utf-8')
    text = text.replace('file="migrations/', 'file="changelog/migrations/').replace('relativeToChangelogFile="true"', 'relativeToChangelogFile="false"')
    if source == 'changelog/tenant.changelog-master.xml' and '0153_fnf_statement' not in text:
        text = text.replace('</databaseChangeLog>', '<include file="changelog/migrations/0153_fnf_statement/fnf_statement.xml" relativeToChangelogFile="false"/>\n</databaseChangeLog>')
    path = directory / name
    path.write_text(text, encoding='utf-8')
    return path


def migrate(label, changelog, schema, tenant=None):
    properties = directory / (label + '.properties')
    properties.write_text('\n'.join([
        f'changeLogFile={changelog.relative_to(workspace).as_posix()}',
        f'url=jdbc:postgresql://127.0.0.1:{manifest["port"]}/{manifest["databases"]["payroll"]}?sslmode=disable',
        'username=controls_fixture', 'password=', 'driver=org.postgresql.Driver',
        f'defaultSchemaName={schema}', 'liquibase.hub.mode=off', 'logLevel=warning',
    ]), encoding='utf-8')
    arguments = [str(java), '-Xms32m', '-Xmx256m', f'-Dliquibase.home={jar.parents[2]}', '-jar', str(jar), f'--defaults-file={properties}',
                 f'--search-path={workspace},{database_root}', 'update']
    if tenant:
        arguments += [f'-Dschema={schema}', f'-DcompanyTenantId={tenant}']
    result = subprocess.run(arguments, cwd=workspace, capture_output=True, text=True, encoding='utf-8', errors='replace', check=False)
    (directory / (label + '.log')).write_text(result.stdout + result.stderr, encoding='utf-8')
    if result.returncode:
        print((result.stdout + result.stderr)[-9000:])
        raise RuntimeError(f'Actual Liquibase {label} failed; owned evidence retained at {directory}')
    print(f'Actual Liquibase {label}: exit 0', flush=True)


if prior is None:
    ops = wrapper('ops.xml', 'changelog/db.changelog-master.xml')
    migrate('ops', ops, 'public')
    # This is fixture metadata, equivalent to the independently provisioned catalog.
    fixture.success("INSERT INTO kabipay_ops.module(id,code,name) SELECT gen_random_uuid(),code,code FROM unnest(ARRAY['EMPLOYEE','ATTENDANCE','LEAVE','PAYROLL','EXPENSE','TAX','WORKFLOW','RECRUITMENT','LOANS']) code ON CONFLICT(code) DO NOTHING")
# Explicit synthetic catalogue entitlements, confined to manifest.payroll.
fixture.success("UPDATE kabipay_ops.module SET is_active=TRUE,is_core=TRUE WHERE code IN ('EMPLOYEE','ATTENDANCE','LEAVE','PAYROLL','EXPENSE','TAX','WORKFLOW','LOANS')")
tenant = str(uuid.uuid4())
schema = fixture.schema('financial_chain')
fixture.success(f"INSERT INTO kabipay_ops.tenant(id,name,status,country,currency,timezone) VALUES('{tenant}','Synthetic controls acceptance','ACTIVE','IN','INR','Asia/Kolkata');INSERT INTO kabipay_ops.tenant_database(id,tenant_id,db_host,db_name,schema_name) VALUES(gen_random_uuid(),'{tenant}','127.0.0.1','{manifest['databases']['payroll']}','{schema}')")
tenant_changelog = wrapper('tenant.xml', 'changelog/tenant.changelog-master.xml')
migrate('tenant', tenant_changelog, schema, tenant)
migrate('tenant-repeat', tenant_changelog, schema, tenant)
receipt_count = fixture.success(f'SELECT count(*) FROM {schema}.databasechangelog')
record = {'kind': 'owned-controls-fullchain-v1', 'sourceManifest': str(Path(sys.argv[1]).resolve()),
          'domain': 'payroll', 'database': manifest['databases']['payroll'], 'schema': schema, 'tenant': tenant,
          'tenantReceipts': int(receipt_count), 'migrationReceiptSha256': fixture.migration_receipt_digest(schema),
          'directory': str(directory)}
receipt = directory / 'receipt.json'
receipt.write_text(json.dumps(record, indent=2), encoding='utf-8')
print(json.dumps(record), flush=True)
