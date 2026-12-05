"""Run one task of a repository's real .platform/tasks.yaml by id: argv exactly as declared, cwd = repo root."""
import subprocess, sys, yaml
root, task_id = sys.argv[1:3]
tasks = yaml.safe_load(open(f"{root}/.platform/tasks.yaml"))["tasks"]
[task] = [t for t in tasks if t["id"] == task_id]
print("declared argv:", task["command"], flush=True)
sys.exit(subprocess.run(task["command"], cwd=root).returncode)
