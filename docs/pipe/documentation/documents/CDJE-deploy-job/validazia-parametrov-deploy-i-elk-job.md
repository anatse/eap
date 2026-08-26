# Валидация параметров Deploy и ELK job

В DOT реализована проверка обязательных и опциональных параметров при запуске Jenkins job перед началом развертывания.

Для Deploy и ELK job проверяются: CONFIG_DIR, overrides (подробнее о параметре в [инструкции](../CDJE-deployment/CDJE-deploy-to-k8s/k8s-configurating-deployment-to-k8s.md)), список сценариев.
