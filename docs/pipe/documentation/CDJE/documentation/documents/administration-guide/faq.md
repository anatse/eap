# Часто встречающиеся проблемы и пути их устранения

## Ошибка доступа к репозиториям

**`Проблема:`** Не созданы репозитории для **common**, пайплайна, репозитория приложения или нет доступа к этим репозиториям (необходим доступ уровня Read/Write).
Данная ошибка также воспроизводится, когда в созданные репозитории не был сделан инициализационный коммит:

```
11:43:40  ERROR: Error cloning remote repo 'origin'
11:43:40  hudson.plugins.git.GitException: Command "git fetch --tags --progress ssh://<git@stash devops sandbox>/CI00380023_efs_ukofl_pipeline_mmv.git +refs/heads/*:refs/remotes/origin/*" returned status code 128:
11:43:40  stdout:
11:43:40  stderr: Repository not found
11:43:40  The requested repository does not exist, or you do not have permission to access it.
11:43:40  fatal: Could not read from remote repository.
11:43:40
11:43:40  Please make sure you have the correct access rights
11:43:40  and the repository exists.
11:43:40
```

***

```
11:45:04  Сборка прервана из-за ошибки:
11:45:04  <..>.devops.UFSResultException: hudson.AbortException: Error cloning remote repo 'origin'
```

**`Решение:`** Создать отсутствующий репозиторий/репозитории и получить к нему/к ним доступ для используемой учетной записи.

Полноценной и обширной базы знаний по ошибкам эксплуатации не накоплено.
