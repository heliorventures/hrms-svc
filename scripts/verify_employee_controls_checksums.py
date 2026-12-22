"""Read-only current-source 0157 checksums for two explicit owned schemas."""
import argparse
import hashlib
import json
from pathlib import Path
import re
import subprocess
import uuid
from zipfile import ZipFile

WORKSPACE = Path(__file__).resolve().parents[2]
DATABASE = WORKSPACE / 'hrms-database'
CHANGESET = 'changelog/migrations/0157_probation_applicability/probation_applicability.xml'
XML = DATABASE / CHANGESET
MASTER = DATABASE / 'changelog/tenant.changelog-master.xml'
JAVA = DATABASE / 'vendor/jre/jdk-17.0.20+8-jre/bin/java.exe'
JAR = DATABASE / 'node_modules/liquibase/dist/liquibase/internal/lib/liquibase-core.jar'
LEDGER = WORKSPACE / '.superpowers/sdd/configurable-controls-20261217'
KIND = 'owned-employee-controls-source-checksums-v1'


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def checksum_command(target, directory):
    assert re.fullmatch(r'controls_chain_[0-9]{10,25}', target['schema'])
    assert re.fullmatch(r'hrms_controls_migration_[a-f0-9]{12}', target['database'])
    uuid.UUID(target['tenant'])
    return [str(JAVA), '-Xms32m', '-Xmx256m', '-Dschema=' + target['schema'],
            '-DcompanyTenantId=' + target['tenant'], f'-Dliquibase.home={JAR.parents[2]}',
            '-jar', str(JAR), '--defaults-file=' + str(directory / 'tenant.properties'),
            '--search-path=' + str(WORKSPACE) + ',' + str(DATABASE), 'calculate-checksum',
            '--changelog-file=' + (directory / 'tenant.xml').relative_to(WORKSPACE).as_posix(),
            '--changeset-id=0157-001-probation-applicability', '--changeset-author=kabipay-dev',
            '--changeset-path=' + CHANGESET, '--default-schema-name=' + target['schema'],
            '--username=controls_fixture', '--password=',
            '--url=jdbc:postgresql://127.0.0.1:52735/' + target['database']
            + '?sslmode=disable&options=-c%20default_transaction_read_only%3Don']


def parse_checksum(output, errors=''):
    matches = [line for line in (output + '\n' + errors).splitlines()
               if re.fullmatch(r'9:[a-f0-9]{32}', line)]
    assert len(matches) == 1, 'Require one complete Liquibase version-nine checksum'
    return matches[0]


def validate_results(targets):
    assert targets
    for target in targets:
        assert re.fullmatch(r'9:[a-f0-9]{32}', target['expectedChecksum'])
        assert target['liveChecksum'] == target['expectedChecksum'], 'Target differs from its own current-source checksum'


def validate_proof_contents(proof, inputs, sources):
    assert proof['kind'] == KIND and proof['liquibaseVersion'] == '4.28.0'
    assert proof['inputs'] == inputs and proof['sourceFiles'] == sources
    assert str(XML) in sources, 'Current 0157 source must be bound'
    validate_results(proof['targets'])


def source_hashes(target_paths):
    files = [XML, MASTER]
    expected_wrapper = MASTER.read_text(encoding='utf-8').replace(
        'file="migrations/', 'file="changelog/migrations/').replace(
        'relativeToChangelogFile="true"', 'relativeToChangelogFile="false"')
    for target_path in target_paths:
        wrapper = target_path.parent / 'tenant.xml'
        assert wrapper.read_text(encoding='utf-8') == expected_wrapper, 'Wrapper differs from the current master'
        files.extend([wrapper, target_path.parent / 'tenant.properties'])
    return {str(path): digest(path) for path in files}


def validate_proof(proof_path, inputs, target_paths, targets):
    proof_path = proof_path.resolve(strict=True)
    assert proof_path.parent == LEDGER.resolve(strict=True)
    assert proof_path.name == 'employee-controls-source-checksums.json'
    proof = json.loads(proof_path.read_text(encoding='utf-8'))
    validate_proof_contents(proof, inputs, source_hashes(target_paths))
    assert len(proof['targets']) == len(targets) == 2
    for result, target_path, target in zip(proof['targets'], target_paths, targets):
        assert result['targetReceipt'] == str(target_path)
        assert result['schema'] == target['schema'] and result['tenant'] == target['tenant']
        assert result['migrationReceiptSha256'] == target['migrationReceiptSha256']
        assert result['command'] == checksum_command(target, target_path.parent)
    return proof


def main():
    from owned_controls_fixture import ControlsFixture
    from prepare_employee_controls_owned import read, validate_records, validate_witness_attempt, verify_chain
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('original_receipt')
    parser.add_argument('passed_witness_receipt')
    parser.add_argument('passed_witness_attempt')
    args = parser.parse_args()
    paths = [Path(value).resolve(strict=True) for value in
             (args.original_receipt, args.passed_witness_receipt, args.passed_witness_attempt)]
    original_path, witness_path, attempt_path = paths
    original, witness, attempt = map(read, paths)
    manifest_path = Path(original['sourceManifest']).resolve(strict=True)
    target_paths = [Path(record['targetReceipt']).resolve(strict=True) for record in (original, witness)]
    targets = list(map(read, target_paths))
    manifest = read(manifest_path)
    validate_records(manifest_path, target_paths[0], original_path, witness_path,
                     manifest, targets[0], original, targets[1], witness)
    validate_witness_attempt(attempt_path, witness_path, witness, attempt, digest(witness_path))
    inputs = {str(path): digest(path) for path in [manifest_path, *paths, *target_paths]}
    sources = source_hashes(target_paths)
    proof_path = LEDGER / 'employee-controls-source-checksums.json'
    assert not proof_path.exists(), 'Never overwrite checksum evidence'
    with ZipFile(JAR) as archive:
        assert 'Liquibase-Version: 4.28.0' in archive.read('META-INF/MANIFEST.MF').decode()
    tool = dict(java=str(JAVA), javaSha256=digest(JAVA), jar=str(JAR), jarSha256=digest(JAR))
    fixture = ControlsFixture(manifest_path, 'migration')
    results = []
    nonce = uuid.uuid4().hex
    for index, (target_path, target) in enumerate(zip(target_paths, targets)):
        live = verify_chain(fixture, manifest, target)
        command = checksum_command(target, target_path.parent)
        result = subprocess.run(command, cwd=WORKSPACE, capture_output=True, text=True,
                                encoding='utf-8', errors='replace', timeout=60, check=False)
        log = LEDGER / f'employee-controls-checksum-{nonce}-{index}.log'
        with log.open('xb') as handle:
            handle.write((result.stdout + result.stderr).encode('utf-8'))
        assert result.returncode == 0, f'Read-only checksum failed; inspect {log}'
        expected = parse_checksum(result.stdout, result.stderr)
        entry = dict(targetReceipt=str(target_path), schema=target['schema'], tenant=target['tenant'],
                     migrationReceiptSha256=target['migrationReceiptSha256'], command=command,
                     liveChecksum=live, expectedChecksum=expected, log=str(log), logSha256=digest(log))
        validate_results([entry])
        results.append(entry)
        print(f'Current-source checksum matches: {target_path.parent.name}', flush=True)
    assert inputs == {str(path): digest(path) for path in [manifest_path, *paths, *target_paths]}
    assert sources == source_hashes(target_paths), 'Current source changed during calculation'
    proof = dict(kind=KIND, liquibaseVersion='4.28.0', inputs=inputs, sourceFiles=sources,
                 tool=tool, targets=results)
    with proof_path.open('xb') as handle:
        handle.write(json.dumps(proof, indent=2).encode('utf-8'))
    print('Immutable current-source checksum proof:', proof_path)


if __name__ == '__main__':
    main()
