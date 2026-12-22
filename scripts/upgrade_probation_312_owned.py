"""Apply the registered real tenant chain to the single sealed 312 fixture."""
import hashlib
import json
from pathlib import Path
import subprocess

from owned_controls_fixture import ControlsFixture
from prepare_probation_312_upgrade import MANIFEST, RECEIPT, SCHEMA, TENANT, DIGEST, write_new


def main():
    manifest_path, receipt_path = MANIFEST.resolve(strict=True), RECEIPT.resolve(strict=True)
    manifest = json.loads(manifest_path.read_text(encoding='utf-8-sig'))
    receipt = json.loads(receipt_path.read_text(encoding='utf-8'))
    snapshot_path = receipt_path.parent / 'old312-probation-snapshot.json'
    before = json.loads(snapshot_path.read_text(encoding='utf-8'))
    assert manifest['port'] == 52735 and manifest['host'] == '127.0.0.1'
    assert receipt['schema'] == before['schema'] == SCHEMA and receipt['tenant'] == before['tenant'] == TENANT
    assert receipt['migrationReceiptSha256'] == DIGEST and receipt['tenantReceipts'] == 312
    assert before['sourceReceipt'] == str(receipt_path)
    assert before['receiptSha256'] == hashlib.sha256(receipt_path.read_bytes()).hexdigest()
    assert before['seedSha256'] == hashlib.sha256((receipt_path.parent / 'old312-probation-seed.sql').read_bytes()).hexdigest()
    fixture = ControlsFixture(manifest_path, 'migration')
    assert Path(fixture.success('SHOW data_directory')).resolve(strict=True) == Path(manifest['data']).resolve(strict=True)
    assert fixture.success(f'SELECT tenant_id::text FROM {SCHEMA}.tenant_email_settings') == TENANT
    assert fixture.success(f'SELECT count(*) FROM {SCHEMA}.databasechangelog') == '312'
    assert fixture.migration_receipt_digest(SCHEMA) == DIGEST
    assert fixture.success(f"SELECT count(*) FROM kabipay_ops.tenant_database WHERE tenant_id='{TENANT}' AND db_name='{receipt['database']}' AND schema_name='{SCHEMA}'") == '1'
    current = json.loads(fixture.success(f'''SELECT jsonb_build_object(
      'employees',(SELECT jsonb_agg(to_jsonb(e) ORDER BY id) FROM {SCHEMA}.employee e),
      'users',(SELECT jsonb_agg(to_jsonb(u) ORDER BY id) FROM {SCHEMA}."user" u),
      'policies',(SELECT jsonb_agg(to_jsonb(p) ORDER BY id) FROM {SCHEMA}.probation_policy_version p),
      'workflows',(SELECT jsonb_agg(to_jsonb(w) ORDER BY id) FROM {SCHEMA}.workflow w),
      'steps',(SELECT jsonb_agg(to_jsonb(s) ORDER BY id) FROM {SCHEMA}.workflow_step s),
      'cases',(SELECT jsonb_agg(to_jsonb(c) ORDER BY id) FROM {SCHEMA}.probation_case_revision c))::text'''))
    assert current == before['snapshot'], 'Old fixture changed after its sealed snapshot'
    directory = receipt_path.parent / 'probation-upgrade'
    directory.mkdir()
    workspace = fixture.workspace
    database_root = workspace / 'hrms-database'
    text = (database_root / 'changelog/tenant.changelog-master.xml').read_text(encoding='utf-8')
    text = text.replace('file="migrations/', 'file="changelog/migrations/').replace('relativeToChangelogFile="true"', 'relativeToChangelogFile="false"')
    wrapper = directory / 'tenant.xml'
    write_new(wrapper, text)
    java = database_root / 'vendor/jre/jdk-17.0.20+8-jre/bin/java.exe'
    jar = database_root / 'node_modules/liquibase/dist/liquibase/internal/lib/liquibase-core.jar'
    assert java.is_file() and jar.is_file()
    properties = directory / 'tenant.properties'
    write_new(properties, '\n'.join([f'changeLogFile={wrapper.relative_to(workspace).as_posix()}',
        f'url=jdbc:postgresql://127.0.0.1:{manifest["port"]}/{manifest["databases"]["migration"]}?sslmode=disable',
        'username=controls_fixture', 'password=', 'driver=org.postgresql.Driver',
        f'defaultSchemaName={SCHEMA}', 'liquibase.hub.mode=off', 'logLevel=warning']))
    for label in ('upgrade', 'repeat'):
        command = [str(java), '-Xms32m', '-Xmx256m', f'-Dliquibase.home={jar.parents[2]}', '-jar', str(jar),
                   f'--defaults-file={properties}', f'--search-path={workspace},{database_root}', 'update',
                   f'-Dschema={SCHEMA}', f'-DcompanyTenantId={TENANT}']
        result = subprocess.run(command, cwd=workspace, capture_output=True, text=True, encoding='utf-8', errors='replace', check=False)
        write_new(directory / (label + '.log'), result.stdout + result.stderr)
        if result.returncode:
            raise RuntimeError(f'Liquibase {label} failed; see {directory / (label + ".log")}')
    after = json.loads(fixture.success(f'''SELECT jsonb_build_object(
      'employees',(SELECT jsonb_agg(to_jsonb(e)-'probation_fact_revision' ORDER BY id) FROM {SCHEMA}.employee e),
      'users',(SELECT jsonb_agg(to_jsonb(u) ORDER BY id) FROM {SCHEMA}."user" u),
      'policies',(SELECT jsonb_agg(to_jsonb(p)-'applicability_mode'-'employment_types' ORDER BY id) FROM {SCHEMA}.probation_policy_version p),
      'workflows',(SELECT jsonb_agg(to_jsonb(w) ORDER BY id) FROM {SCHEMA}.workflow w),
      'steps',(SELECT jsonb_agg(to_jsonb(s) ORDER BY id) FROM {SCHEMA}.workflow_step s),
      'cases',(SELECT jsonb_agg(to_jsonb(c)-'admission_id' ORDER BY id) FROM {SCHEMA}.probation_case_revision c))::text'''))
    assert after == before['snapshot'], 'Old employee, login, policy or workflow business data changed'
    assert fixture.success(f"SELECT count(*) FROM {SCHEMA}.probation_policy_version WHERE applicability_mode='UNCONFIGURED' AND employment_types='[]'::jsonb") == '1'
    assert fixture.success(f'SELECT count(*) FROM {SCHEMA}.probation_admission') == '0'
    assert fixture.success(f'SELECT count(*) FROM {SCHEMA}.probation_case_revision WHERE admission_id IS NULL') == '1'
    assert fixture.success(f'SELECT count(*) FROM {SCHEMA}.databasechangelog') == '313'
    result = {'kind': 'owned-probation-312-upgrade-v1', 'schema': SCHEMA, 'tenant': TENANT,
              'beforeSnapshotSha256': hashlib.sha256(snapshot_path.read_bytes()).hexdigest(),
              'migrationReceiptSha256': fixture.migration_receipt_digest(SCHEMA), 'tenantReceipts': 313}
    write_new(directory / 'receipt.json', json.dumps(result, indent=2) + '\n')
    print(f'Preserved old-chain snapshot after actual upgrade and repeat: {directory / "receipt.json"}')


if __name__ == '__main__':
    main()
