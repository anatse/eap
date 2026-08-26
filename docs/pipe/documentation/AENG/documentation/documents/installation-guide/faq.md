# Часто встречающиеся проблемы и пути их устранения

1. При возникновении ошибки

    ```
    stderr: git@<host-name>: Permission denied (publickey).
    fatal: Could not read from remote repository.

    Please make sure you have the correct access rights
    and the repository exists.
    ```

   или

    ```
    stderr: fatal: Authentication failed for 'https://<host-name>/autoinstaller-assembly.git/'
    ```

   необходимо проверить наличия прав доступа ТУЗ у владельца инсталляции.

2. Если Jenkins job переходит в режим ожидания на строке лога:

    ```
    There are no nodes with the label ‘aaaaa’
    ```
   то необходимо проверить корректность имени, указанного в качестве переменной `NODE`. Если указано корректное имя, то следует обратиться к администратору Jenkins с целью проверить узел в статусе `offline`.
