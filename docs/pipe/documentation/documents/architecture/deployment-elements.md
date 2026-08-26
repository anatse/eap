# Элементы развертывания

## Компонент Deploy tools (CDJE)

| Название элемента развертывания | Тип | Названия компонентов                            | Среда исполнения 
|---------------------------------|-----|-------------------------------------------------|-------------------------------| 
| service_job.zip                 | zip | Service Job                                     | Jenkins                       | 
| pipeline.zip                    | zip | Deploy Job, Service Job, Security Job, AutoTest Job | Jenkins                       | 
| orchestration_job.zip           | zip | Orchestration Job                               | Jenkins                       | 
| scheduler_job.zip               | zip | Scheduler Job                                   | Jenkins                       | 
| common_base.zip                 | zip | Base common (common, pipeline, repo)            | Platform V DevOps Tools (DOT) | 
| migration.zip                   | zip | Migration, Common                               | Platform V DevOps Tools (DOT) | 
| merge-maven-plugin.jar          | jar | merge-maven-plugin                              | Maven                         | 
| ansible_scripts.zip             | zip | ansible_scripts                                 | Linux                         |
| pipeline_scripts.zip            | zip | pipeline_scripts                                | Linux                         |

## Компонент Delivery Tools (DTDS)

| Название элемента развертывания | Тип          | Названия компонентов | Среда исполнения |
|---------------------------------|--------------|----------------------|------------------|
| Git-репозитории библиотек       | Репозиторий  | Все компоненты       | Jenkins          |
| Jenkins job                     | Jenkins job  | Все компоненты       | Jenkins          |

## Компонент Build tools (CIJE)

| Название элемента развертывания | Тип          | Названия компонентов | Среда исполнения |
|---------------------------------|--------------|----------------------|------------------|
| Git-репозитории библиотек       | Репозиторий  | Все компоненты       | Jenkins          
| Jenkins job                     | Jenkins job  | Все компоненты       | Jenkins          

## Компонент AutoInstaller (AENG)

| Название элемента развертывания                                        | Тип         | Названия компонентов                    | Среда исполнения |
|------------------------------------------------------------------------|-------------|-----------------------------------------|------------------|
| Git-репозиторий с Jenkins библиотекой                                  | Репозиторий | Код Jenkins библиотеки                  | Jenkins          |
| Jenkins job                                                            | Jenkins job | Настроенная Jenkins библиотека AENG     | Jenkins          |
| Nexus дистрибутив с исполняемыми файлами AENG                          | Архив       | Исполняемый файл AENG и типовые скрипты | Jenkins          |
| Git-репозиторий с файлами сценариев AENG (дистрибутивом AutoInstaller) | Репозиторий | Файлы сценариев и их параметров         | Jenkins          |
