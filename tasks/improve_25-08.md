1. Добавить поиск репозиториев по используемому языку (rust, java, etc)
2. Ошибка не должан появлять есл иэто первй комит - Something went wrong Error: GET commit diff -> HTTP 400: this is a root commit (no parent) — diffing it is not yet supported
   Можно просто написать что не с чем сравнивать
3. Коментарии на diff в истории комитов не нужны, они нужны только в привязке к pull request
4. Создание ветки нужно не само по себе, а кнопка из другой ветки
5. Не работает переход по ссылкам из md файлоа. Например, https://localhost:5173/repos/8099b55b-9f5d-4c55-ae57-0f109ca80a3c/tree, при попытке перехода по ссылке https://localhost:5173/repos/8099b55b-9f5d-4c55-ae57-0f109ca80a3c/self-ident.md - ничего не отображается, потому что ссылка неправильная. Отсутствет часть blobs
   