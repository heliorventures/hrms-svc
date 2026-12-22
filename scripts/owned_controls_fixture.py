"""Native SQL checks restricted to this run's disposable loopback cluster."""
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import time
import xml.etree.ElementTree as ET


class ControlsFixture:
    def __init__(self, manifest_path, domain):
        manifest_path = Path(manifest_path).resolve(strict=True)
        manifest = json.loads(manifest_path.read_text(encoding='utf-8-sig'))
        self.workspace = Path(__file__).resolve().parents[2]
        root = Path(manifest['root']).resolve(strict=True)
        assert manifest['kind'] == 'owned-local-controls-fixture-v1'
        assert manifest_path.parent == root and root.parent == self.workspace / '.codex-tmp'
        assert re.fullmatch(r'controls-fixture-[a-f0-9]{32}', root.name)
        assert manifest['host'] == '127.0.0.1' and manifest['user'] == 'controls_fixture'
        data_directory = Path(manifest['data']).resolve(strict=True)
        assert data_directory == (root / 'data').resolve(strict=True), 'manifest data directory must belong to this owned root'
        if manifest.get('purpose') == 'payment-review-fresh-v1':
            reviewed = Path(manifest['reviewedSourceReceipt']).resolve(strict=True)
            assert hashlib.sha256(reviewed.read_bytes()).hexdigest() == manifest['reviewedSourceReceiptSha256'], 'reviewed payment source receipt changed'
            verifier = self.workspace / '.superpowers/sdd/review-remediation-20261220/payment-source-receipt.py'
            subprocess.run([sys.executable, str(verifier), '--verify', str(reviewed)], check=True)
        assert domain in ('auth', 'employee', 'payroll', 'leave', 'migration')
        database = manifest['databases'][domain]
        assert database == f"hrms_controls_{domain}_{manifest['fixtureId'][:12]}"
        port = manifest['port']
        assert isinstance(port, int) and 1024 < port < 65536
        self.args = ['C:/Program Files/PostgreSQL/17/bin/psql.exe', '-X', '-w', '-q', '-v', 'ON_ERROR_STOP=1',
                     '-h', manifest['host'], '-p', str(port), '-U', manifest['user'], '-d', database, '-At']
        actual = self.success("SELECT current_database()||'|'||current_user||'|'||host(inet_server_addr())||'|'||inet_server_port()")
        assert actual == f'{database}|controls_fixture|127.0.0.1|{port}'
        assert Path(self.success('SHOW data_directory')).resolve(strict=True) == data_directory, 'connected server data directory does not match owned fixture'

    def execute(self, sql):
        child_env = os.environ.copy()
        child_env['PGCLIENTENCODING'] = 'UTF8'
        return subprocess.run(self.args, input=sql, capture_output=True, text=True,
                              encoding='utf-8', errors='strict', env=child_env, check=False)

    def success(self, sql):
        result = self.execute(sql)
        assert result.returncode == 0, result.stderr
        return result.stdout.strip()

    def schema(self, prefix):
        assert re.fullmatch(r'[a-z][a-z_]{1,25}', prefix)
        schema = prefix + '_' + str(time.time_ns())
        self.success(f'CREATE SCHEMA {schema}')
        return schema

    def migration_receipt_digest(self, schema):
        assert re.fullmatch(r'[a-z][a-z_0-9]{1,62}', schema)
        rows = json.loads(self.success(
            f"SELECT jsonb_agg(jsonb_build_array(id,author,filename,md5sum,exectype) "
            f"ORDER BY orderexecuted,id,author,filename)::text FROM {schema}.databasechangelog"
        ))
        assert isinstance(rows, list) and rows
        canonical = json.dumps(rows, ensure_ascii=False, separators=(',', ':')).encode('utf-8')
        return hashlib.sha256(canonical).hexdigest()

    def sql_migration(self, relative_path, schema, change_id):
        assert re.fullmatch(r'[a-z][a-z_0-9]{1,62}', schema)
        xml = ET.parse(self.workspace / relative_path)
        ns = {'l': 'http://www.liquibase.org/xml/ns/dbchangelog'}
        changes = [change for change in xml.getroot().findall('l:changeSet', ns) if change.attrib['id'] == change_id]
        assert len(changes) == 1
        change = changes[0]
        assert all(child.tag.rsplit('}', 1)[-1] in ('sql', 'rollback', 'comment') for child in change), 'This SQL fixture cannot execute other Liquibase operations/preconditions'
        statements = change.findall('l:sql', ns)
        assert statements
        for sql in statements:
            self.success(f'BEGIN;SET search_path={schema};\n' + sql.text.replace('${schema}', schema) + '\nCOMMIT;')
