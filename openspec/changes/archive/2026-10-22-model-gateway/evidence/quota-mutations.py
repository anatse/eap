import argparse
import os
from pathlib import Path
import signal
import subprocess

parser = argparse.ArgumentParser(description='Run gateway quota mutations with bounded process groups and byte-exact restoration.')
parser.add_argument('--target-dir', type=Path, required=True)
parser.add_argument('--output', type=Path, required=True)
args = parser.parse_args()
ROOT = Path(__file__).resolve().parents[4]
TARGET = str(args.target_dir.resolve())
OUTPUT = args.output.resolve()
OUTPUT.mkdir(parents=True, exist_ok=False)
(OUTPUT / 'runner.pid').write_text(str(os.getpid()))
ENV = dict(os.environ, CARGO_TARGET_DIR=TARGET)
SERVER = ['cargo', 'test', '-p', 'server', '--bin', 'server', 'model_gateway_quota_tests', '--', '--nocapture', '--test-threads=1']
WORKERS = SERVER[:6] + ['two_real_workers_share_one_deployment_budget_through_the_gateway_and_the_refused_one_never_reaches_the_provider'] + SERVER[7:]
GATEWAY = ['cargo', 'test', '-p', 'model-gateway', '--test', 'gateway', 'that_cannot_be_', '--', '--nocapture', '--test-threads=1']
FILES = ['apps/model-gateway/src/lib.rs', 'apps/server/src/managed_job_intents.rs', 'apps/agent-controller/src/lib.rs', 'apps/model-gateway/src/admission.rs', 'apps/agent-controller/src/worker_explore.rs']
BACKUPS = {name: (ROOT / name).read_bytes() for name in FILES}
for name, data in BACKUPS.items():
    (OUTPUT / (name.replace('/', '_') + '.backup')).write_bytes(data)

ACTIVE = None

def interrupted(signum, _frame):
    if ACTIVE is not None and ACTIVE.poll() is None:
        os.killpg(ACTIVE.pid, signal.SIGKILL)
        ACTIVE.wait()
    raise SystemExit(128 + signum)

signal.signal(signal.SIGTERM, interrupted)
signal.signal(signal.SIGINT, interrupted)

def run(label, command, timeout=1200):
    global ACTIVE
    path = (OUTPUT / (label + '.log'))
    with path.open('w') as log:
        child = subprocess.Popen(command, cwd=ROOT, env=ENV, stdout=log, stderr=subprocess.STDOUT, start_new_session=True)
        ACTIVE = child
        try:
            code = child.wait(timeout=timeout)
        except subprocess.TimeoutExpired:
            os.killpg(child.pid, signal.SIGKILL)
            child.wait()
            code = 124
    try:
        os.killpg(child.pid, signal.SIGKILL)
    except ProcessLookupError:
        pass
    ACTIVE = None
    print(label, code, flush=True)
    return code, path.read_text(errors='replace')

def restore():
    for name, data in BACKUPS.items():
        path = ROOT / name
        path.write_bytes(data)
        backup = (OUTPUT / (name.replace('/', '_') + '.backup'))
        subprocess.run(['cmp', str(backup), str(path)], check=True)
        path.touch()

def replace_once(text, old, new):
    assert text.count(old) == 1, (old, text.count(old))
    return text.replace(old, new)

def grant_status(text):
    start = text.index('Err(Error::Unavailable(error)) => {')
    end = text.index('Err(_) => return refuse_grant()', start)
    part = replace_once(text[start:end], 'return refuse(StatusCode::SERVICE_UNAVAILABLE, "platform_unavailable");', 'return refuse_grant();')
    return text[:start] + part + text[end:]

def catalog_status(text):
    start = text.index('let deployment = match state.catalog.get(deployment_id).await {')
    end = text.index('if deployment.kind != CatalogKind::Deployment', start)
    part = replace_once(text[start:end], 'return refuse(StatusCode::SERVICE_UNAVAILABLE, "platform_unavailable");', 'return refuse_deployment();')
    return text[:start] + part + text[end:]

def early_due(text):
    start = text.index('const LIST_DUE_RETRIES_SQL:')
    end = text.index(';', start)
    part = replace_once(text[start:end], '(retry.not_before IS NULL OR retry.not_before <= now())', 'true')
    part = replace_once(part, 'pause.paused_until > now()', 'false')
    return text[:start] + part + text[end:]

def new_identity(text):
    start = text.index('pub async fn create_agent_run(')
    end = text.index('let status = response.status();', start)
    part = replace_once(text[start:end], '"id": run_id,', '"id": serde_json::Value::Null,')
    return text[:start] + part + text[end:]

def report_before_checkpoint(text):
    saved = '                        self.checkpoint_explore(&state, &reason).await?;\n'
    start = text.index(saved)
    end = text.index('                        return Err(error);', start)
    block = text[start:end]
    return text[:start] + block.replace(saved, '') + saved + text[end:]

cases = [
    ('red-report-before-checkpoint', FILES[4], report_before_checkpoint,
     ['cargo', 'test', '-p', 'agent-controller', '--bin', 'agent-worker', 'deployment_budget_refusal_checkpoints_explore_before_cold_resume', '--', '--nocapture']),
    ('red-grant-401', FILES[0], grant_status, GATEWAY),
    ('red-catalog-404', FILES[0], catalog_status, GATEWAY),
    ('red-quota-disabled', FILES[3], lambda s: replace_once(s, '&DeploymentSettings::from_body(&deployment.body),', '&DeploymentSettings { token_limit: Some(i64::MAX), ..DeploymentSettings::from_body(&deployment.body) },'), SERVER[:6] + ['a_hundred_simultaneous_gateway_calls_fill_a_deployment_that_holds_ten_and_not_one_more'] + SERVER[7:]),
    ('red-wait-bypassed', FILES[1], early_due, WORKERS),
    ('red-child-identity-lost', FILES[2], new_identity, WORKERS),
]
try:
    for label, name, mutate, command in cases:
        (ROOT / name).write_text(mutate(BACKUPS[name].decode()))
        try:
            code, output = run(label, command)
            assert code not in (0, 124), f'{label}: mutation survived or timed out'
            assert 'test result: FAILED' in output and 'error[E' not in output, f'{label}: not a test assertion failure'
            expected = {
                'red-report-before-checkpoint': 'deployment_budget_refusal_checkpoints_explore_before_cold_resume',
                'red-grant-401': 'a_grant_that_cannot_be_checked_for_want_of_the_database_is_503_and_not_401',
                'red-catalog-404': 'a_deployment_that_cannot_be_read_for_want_of_the_database_is_503_and_a_missing_one_is_404',
                'red-quota-disabled': 'a_hundred_simultaneous_gateway_calls_fill_a_deployment_that_holds_ten_and_not_one_more',
                'red-wait-bypassed': WORKERS[6],
                'red-child-identity-lost': WORKERS[6],
            }[label]
            assert expected in output.rsplit('\nfailures:\n', 1)[-1], f'{label}: the intended test did not fail'
        finally:
            restore()
    for label, command in [('green-gateway', GATEWAY), ('green-server', SERVER)]:
        code, _ = run(label, command)
        assert code == 0, label
finally:
    restore()
print('all mutations failed; cmp passed; sources touched; final tests green', flush=True)
