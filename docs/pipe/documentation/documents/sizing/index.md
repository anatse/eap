---
group: Общие документы
info:
  cybersec_check_required: false
  visibility_zones: [full]
---

# Методика расчета сайзинга

Документ содержит методику расчета сайзинга, учитывающую требования к программному продукту.

Продукт Platform V DevOps Tools (DOT) не предъявляет требований к hardware конфигураций инфраструктуры для развертывания своей инсталляции.

При расчете сайзинга hardware конфигураций необходимо руководствоваться требованиями, предъявляемыми инфраструктурными инструментами **_DevOps_**, необходимыми для развертывания инсталляции DOT:

| Управление процессом CI/CD | Версионное хранение дистрибутивов | Управление конфигурацией и настройка среды |
| --- | --- | --- |
| 1. Версия Jenkins не ниже, чем: 2.118 <br>   ◦ Версии устанавливаемых плагинов указаны в файле _jenkins_plugins.yml_ <br>   ◦ Разрешенные методы указаны в файле _jenkins_approved_signatures.yml_ <br><br> 2. Для функционирования продукта Platform V DevOps Tools (DOT) достаточно одного узла Jenkins в минимальной конфигурации в соответствии с рекомендациями https://www.jenkins.io/doc/book/installing/linux/ <br><br> Minimum hardware requirements: <br>   ◦ 256 MB of RAM <br>   ◦ 1 GB of drive space (although 10 GB is a recommended minimum if running <br>  Jenkins as a Docker container) <br><br> Recommended hardware configuration for a small team: <br>   ◦ 4 GB+ of RAM <br>   ◦ 50 GB+ of drive space | 1. Nexus Repository Manager версии <br> Nexus-public ver. 3.38.1-01 <br><br> 2. Для функционирования продукта достаточно инсталляции  Nexus Repository Manager в минимальной конфигурации в соответствии с рекомендациями – https://help.sonatype.com/repomanager3/product-information/system-requirements <br><br>   a) CPU requirements minimum: 4 <br>   b) Memory Requirements minimum 8GB | GitLab <br> (Community Edition 14.4.5-ee) <br><br> `Опционально существует возможность использования сервиса Atlassian Bitbucket версии не ниже v6.10.0` <br><br> 2. Для функционирования продукта достаточно инсталляции  GitLab (или Atlassian Bitbucket) в минимальной конфигурации в соответствии с рекомендациями (https://confluence.atlassian.com/bitbucketserver/ ): <br><br>   a) CPU requirements minimum: 2+ <br>   b) Memory Requirements minimum 3GB+
