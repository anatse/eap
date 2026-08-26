# Копирование лог-файлов сборки на сервер логирования

Чтобы настроить копирование лог-файлов сборки на сервер логирования, необходимо выполнить следующие шаги: 

1. В common.conf.yml указать адрес хоста веб-сервера и путь к каталогу с лог-файлами:

   ```yaml
   ### Сервер логирования для хранения лог-файлов сборок ###
   JOB_LOG_HOST: "<HOST-NAME>"
   log_root_path: "/build_logs/log_root"
   ```

   Или указать сервер в inventory (с паролем или SSH-ключом):

   ```
   [job_log_copy]
   log_host ansible_host=<HOST-NAME> ansible_user="{{ JOB_LOG_USER }}" ansible_ssh_private_key_file="{{ log_copy_ssh_cred }}"
   ```

2. В passwords.conf или Hashicorp добавить переменные, которые будут использованы для подключения к серверу по SSH:

   ```yaml
   # log server autorization secret values
   JOB_LOG_USER: "username"
   JOB_LOG_PASS: "password"
   ```

3. В environment.json (DEPRECATED) в настройках среды выставить параметр `"jobLogCopy": "true"`:

   ```json
   {
      "__default": {
         //...
      },

      //...
     "dev": {
       //...
       "jobLogCopy": "true",
       //...
     }
   }
   ```

Пример сообщения в логах в случае успешной работы JOB_LOG_COPY:

![](./resources/1.png)
