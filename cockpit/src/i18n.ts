import { useSyncExternalStore } from "react";
import type { LensGroup, LensRule } from "./types";

export type Lang = "en" | "ru";

const STORAGE_KEY = "bimmux_cockpit_lang";

const en = {
  // Boot and shell
  "boot.starting": "Starting bimmux Cockpit…",
  "boot.failed": "Cockpit could not start its backend.",
  "drop.hint": "Drop a model or project folder to open it",
  "status.ready": "Ready",

  // Workspace state
  "state.starting": "Starting",
  "state.lanReview": "LAN review",
  "state.syncing": "Syncing",
  "state.syncFailed": "Last sync failed",
  "state.clashes": "Clashes found",
  "state.scripts": "Scripts blocked",
  "state.sharing": "Sharing on LAN",
  "state.ok": "In sync",

  // Header
  "tabs.label": "Open projects",
  "tabs.close": "Close project",
  "tabs.closeNamed": "Close {name}",
  "open.title": "Open a project",
  "open.file": "Open Model File…",
  "open.fileHint": ".bimc, .skp, .3dm, .ir.json",
  "open.folder": "Open Project Folder…",
  "open.folderHint": "Folder with .bimmux/ settings & models",
  "open.dialogFile": "Open BIM Model File",
  "open.dialogFolder": "Open BIM Project Folder",
  "open.sources": "BIM Sources",
  "open.pathLabel": "Path to a model file or project folder",
  "open.pathHint": "A .bimc, .skp, .3dm or .ir.json file, or a folder",
  "open.submit": "Open",
  "revit.running": "{sessions} running",
  "revit.notRunning": "Revit is not running",
  "readonly.label": "Read-only",
  "readonly.hint": "You are viewing a shared session. Tickets stay open for comments.",
  "lan.button": "Share LAN",
  "lan.buttonOn": "Sharing",
  "lan.hint": "Share open projects on the studio network",
  "lan.title": "Share on LAN",
  "lan.body":
    "Teammates on this network can explore the models, read metrics and add tickets. They cannot sync to Revit or change files.",
  "lan.copy": "Copy link",
  "lan.start": "Start sharing on :8780",
  "lan.stop": "Stop sharing",
  "theme.toLight": "Switch to light theme",
  "theme.toDark": "Switch to dark theme",
  "inspector.hide": "Hide inspector",
  "inspector.show": "Show inspector",
  "inspector.label": "Inspector",
  "inspector.resize": "Resize inspector",
  "win.min": "Minimize",
  "win.max": "Maximize",
  "common.close": "Close",
  "common.cancel": "Cancel",
  "common.working": "Working…",
  "common.checking": "Checking…",
  "common.run": "Run",
  "common.runAgain": "Run again",
  "common.reset": "Reset",
  "common.retry": "Try again",

  // Search
  "search.placeholder": "Search GUID, name, type… (/)",
  "search.label": "Search elements in the active model",
  "search.clear": "Clear search",
  "search.none": "No elements match “{query}”",
  "search.loading": "The model is still loading",
  "search.isolate": "Isolate all {matches}",
  "search.results": "Matching elements",

  // Welcome
  "welcome.title": "Open a model to start",
  "welcome.body":
    "See it in 3D next to its areas, review tickets and clashes, then sync it to Revit.",
  "welcome.file": "Open model file",
  "welcome.folder": "Open project folder",
  "welcome.drop": "Or drop one here: {formats}",
  "welcome.reads": "Reads {formats}",
  "welcome.waitTitle": "Waiting for a project",
  "welcome.waitBody": "You are connected. The model appears here as soon as the host opens one.",

  // Inspector header
  "tab.metrics": "Metrics",
  "tab.tickets": "Tickets",
  "tab.checks": "Checks",
  "tab.view": "View",
  "tab.revit": "Revit",
  "ctx.revision": "Revision {n}",
  "ctx.versus": "vs {name}",
  "ctx.watch": "Watch file for changes",
  "ctx.watchOn": "Watching the file. Saves reload the model.",
  "ctx.watchOff": "Watch the file and reload on save",
  "ctx.sync": "Sync",
  "ctx.syncHint": "Sync: read the source again and recompute",
  "ctx.compare": "Compare with another project",
  "ctx.compareHint": "Compare with another open project",
  "ctx.compareNone": "No comparison",

  // Viewport
  "view.loading": "Loading scene…",
  "view.failed": "The 3D scene did not load",
  "view.showing": "Showing",
  "view.resetHint": "Show the whole model again",
  "view.ticket": "Create ticket",
  "view.ticketHint": "Pin the selected elements and current camera to a review ticket",

  // Settings
  "settings.title": "Settings",
  "settings.general": "General",
  "settings.language": "Language",
  "settings.watch": "Watch opened files",
  "settings.watchHint": "Reload a model when its file is saved",
  "settings.multiKey": "Multi-select key",
  "settings.multiKeyHint": "Hold {key} and click elements to select multiple",

  // View tab
  "v.waiting": "Waiting for the 3D view…",
  "v.display": "Display",
  "v.colorMode": "Color mode",
  "v.kind": "Kind",
  "v.mono": "Mono",
  "v.lens": "Lens",
  "v.diff": "Diff",
  "v.kindHint": "Color by element kind",
  "v.monoHint": "Show the model as white clay",
  "v.lensHint": "Color by type, level, material or parameter",
  "v.diffHint": "Color by changes against the compared project",
  "v.colorBy": "Color by",
  "v.rule.type": "Type",
  "v.rule.level": "Level",
  "v.rule.material": "Material",
  "v.rule.family_tier": "Family tier",
  "v.rule.param": "Parameter value",
  "v.rule.param_missing": "Missing parameter",
  "v.param": "Parameter",
  "v.noParams": "No parameters",
  "v.legend": "Lens groups",
  "v.showAll": "Show all",
  "v.edges": "Edges",
  "v.xray": "X-Ray",
  "v.ports": "MEP ports",
  "v.lighting": "Lighting",
  "v.sunPreset": "Time of day",
  "v.morning": "Morning",
  "v.noon": "Noon",
  "v.evening": "Evening",
  "v.azimuth": "Sun azimuth",
  "v.altitude": "Sun altitude",
  "v.shadows": "Shadows",
  "v.camera": "Camera & Tools",
  "v.projection": "Projection",
  "v.perspective": "Perspective",
  "v.orthographic": "Orthographic",
  "v.fit": "Fit",
  "v.iso": "Iso",
  "v.top": "Top",
  "v.plan": "2D Plan",
  "v.section": "Section box",
  "v.sectionFit": "Fit to selection",
  "v.sectionFitOff": "Select elements in the model first",
  "v.measure": "3D Measure",
  "v.clear": "Clear measurements",
  "v.savePng": "Save PNG",
  compass: "N NE E SE S SW W NW",

  // Metrics
  "m.preset": "Metric preset",
  "m.presetEnvelope": "Envelope & WWR",
  "m.presetVolumes": "Volumes & MEP",
  "m.presetQa": "Model QA",
  "m.add": "Metric",
  "m.addHint": "Add a custom metric to .bimmux/dashboard.yaml",
  "m.storey": "Storey height for massing",
  "m.storeyHint": "Storey height used to slice the massing into floors",
  "m.mm": "mm",
  "m.copyHint": "Copy the CLI command that reproduces this number",
  "m.copyNamed": "Copy CLI command for {name}",
  "m.remove": "Remove custom metric",
  "m.removeNamed": "Remove {name}",
  "m.showIn3d": "{name}: show {n} in 3D",
  "m.showFewer": "Show fewer",
  "m.showAll": "Show all {n}",
  "m.hideBreakdown": "Hide breakdown",
  "m.hideBreakdownNamed": "Hide {name} breakdown",
  "m.showBreakdown": "Show breakdown ({n})",
  "m.empty": "This preset has no metrics for the model.",
  "m.measuring": "Measuring the model…",
  "m.estimated": "~ estimated from geometry",
  "m.declared": "† declared in the source",
  "m.na": "not available",
  "m.outside": "Outside the set limit",
  "m.coverage": "{n} of {total} measured",
  "m.accEstimated": "Estimated from geometry",
  "m.accDeclared": "Declared in the source or by an external script",
  "m.accExact": "Exact",
  "m.accNone": "Not available",
  "m.describe": "{accuracy} (tier {tier}), {n} of {total} elements measured",

  // Metric builder
  "mb.title": "New metric",
  "mb.definition": "Metric definition",
  "mb.query": "Query",
  "mb.formula": "Formula",
  "mb.id": "ID",
  "mb.label": "Label",
  "mb.labelPh": "Usable ratio",
  "mb.aggregate": "Aggregate",
  "mb.quantity": "Quantity",
  "mb.groupBy": "Group by",
  "mb.quantityParam": "Quantity parameter",
  "mb.groupParam": "Group by parameter",
  "mb.whereKind": "Where kind",
  "mb.whereCategory": "Where category",
  "mb.whereClass": "Where class",
  "mb.whereParam": "Where param",
  "mb.equals": "Equals / glob",
  "mb.coeff": "Coeff param",
  "mb.unit": "Unit",
  "mb.failBelow": "Fail below",
  "mb.failAbove": "Fail above",
  "mb.saved": "Saved to .bimmux/dashboard.yaml",
  "mb.save": "Save metric",
  "mb.errId": "Enter a metric ID (e.g. usable_ratio, net_facade).",
  "mb.errFormula": "Enter a formula referencing metric IDs (e.g. 100 * nia / gfa).",
  "mb.errParam": "Enter a parameter name for Quantity (e.g. Apt_No, ADSK_Area).",

  // Tickets
  "t.filter": "Filter tickets",
  "t.all": "All",
  "t.open": "Open",
  "t.resolved": "Resolved",
  "t.bcfHint": "Download tickets as a BCF 2.1 archive",
  "t.new": "New",
  "t.newTitle": "New ticket",
  "t.withElements": "{elements} and camera",
  "t.cameraOnly": "Current camera",
  "t.title": "Title",
  "t.titlePh": "Window sill clashes with duct",
  "t.notes": "Notes",
  "t.priority": "Priority",
  "t.author": "Author",
  "t.optional": "Optional",
  "t.saved": "Saved to .bimmux/issues.json",
  "t.create": "Create ticket",
  "t.emptyAll":
    "No tickets yet. Select elements in the model, then choose New to pin an issue to that exact view.",
  "t.emptyOpen": "Nothing open. Every ticket is resolved.",
  "t.emptyResolved": "No resolved tickets yet.",
  "t.prioTitle": "{priority} priority",
  "t.fly": "Fly to this view in 3D",
  "t.flyNamed": "Show {name} in 3D",
  "t.status": "Ticket status",
  "t.anonymous": "Anonymous",
  "t.comment": "Comment",
  "t.commentPh": "Add a comment",
  "t.send": "Send comment",
  "t.clashTitle": "Clash: {a} × {b}",
  "t.clashBody": "Hard intersection found by the clash check.",
  "status.open": "Open",
  "status.in_progress": "In progress",
  "status.resolved": "Resolved",
  "priority.low": "Low",
  "priority.medium": "Medium",
  "priority.high": "High",
  "priority.critical": "Critical",

  // Checks
  "c.gateTitle": "Workspace scripts are blocked",
  "c.gateBody":
    "This project wants to run scripts you have not approved. Approval is tied to the file hash, so any edit blocks the script again.",
  "c.approve": "Approve hash",
  "c.clash": "Clash detection",
  "c.clashIdle": "Finds hard intersections and clearance violations.",
  "c.total": "Total",
  "c.errors": "Errors",
  "c.warnings": "Warnings",
  "c.toTicket": "Create a ticket from this clash",
  "c.map": "Family mapping",
  "c.mapIdle": "Checks that every family in the model has a Revit match in {file}.",
  "c.families": "Families",
  "c.matched": "Matched",
  "c.unmatched": "Unmatched",

  // Revit
  "r.offTitle": "Revit sync is off in LAN review",
  "r.offBody":
    "This session is read-only. Metrics and tickets still work for everyone on the network.",
  "r.errNoDoc": "Open a Revit document and pin an active target first.",
  "r.sessions": "Running Revit sessions",
  "r.refresh": "Look for Revit again",
  "r.none": "None found. Start Revit 2024, 2025 or 2026 with the {addin} add-in installed.",
  "r.noDoc": "No active document",
  "r.workshared": "workshared",
  "r.guarded": "guarded",
  "r.writable": "writable",
  "r.lock": "Lock",
  "r.unlock": "Unlock",
  "r.lockHint": "Block bimmux from writing to this document",
  "r.unlockHint": "Allow bimmux to write to this document",
  "r.sync": "Sync to Revit",
  "r.pinned": "Pinned to {doc}",
  "r.fallback": "Use fallback types when a Revit type is missing",
  "r.prune": "Delete tracked elements that left the model",
  "r.plan": "Plan changes",
  "r.planAgain": "Plan again",
  "r.capture": "Capture view",
  "r.create": "Create",
  "r.update": "Update",
  "r.skip": "Skip",
  "r.delete": "Delete",
  "r.confirmDelete": "Delete {elements} from {doc}",
  "r.isWorkshared": "This document is workshared, so bimmux will not write to it.",
  "r.isGuarded": "This document is guarded. Unlock it above before applying.",
  "r.apply": "Apply this plan",
  "r.applied": "Applied to {doc}.",
  "r.captureAlt": "Revit view of {doc}",
} as const;

export type MsgKey = keyof typeof en;

const ru: Record<MsgKey, string> = {
  "boot.starting": "Запуск bimmux Cockpit…",
  "boot.failed": "Не удалось запустить сервер Cockpit.",
  "drop.hint": "Отпустите модель или папку проекта, чтобы открыть",
  "status.ready": "Готово",

  "state.starting": "Запуск",
  "state.lanReview": "Просмотр по сети",
  "state.syncing": "Обновление",
  "state.syncFailed": "Ошибка обновления",
  "state.clashes": "Есть коллизии",
  "state.scripts": "Скрипты заблокированы",
  "state.sharing": "Открыт доступ по сети",
  "state.ok": "Всё актуально",

  "tabs.label": "Открытые проекты",
  "tabs.close": "Закрыть проект",
  "tabs.closeNamed": "Закрыть {name}",
  "open.title": "Открыть проект",
  "open.file": "Открыть файл модели…",
  "open.fileHint": ".bimc, .skp, .3dm, .ir.json",
  "open.folder": "Открыть папку проекта…",
  "open.folderHint": "Папка с моделями и настройками .bimmux/",
  "open.dialogFile": "Открыть файл BIM-модели",
  "open.dialogFolder": "Открыть папку BIM-проекта",
  "open.sources": "BIM-модели",
  "open.pathLabel": "Путь к файлу модели или папке проекта",
  "open.pathHint": "Файл .bimc, .skp, .3dm, .ir.json или папка",
  "open.submit": "Открыть",
  "revit.running": "Запущено: {sessions}",
  "revit.notRunning": "Revit не запущен",
  "readonly.label": "Только просмотр",
  "readonly.hint": "Вы смотрите чужой сеанс. Замечания можно добавлять и комментировать.",
  "lan.button": "Доступ по сети",
  "lan.buttonOn": "Доступ открыт",
  "lan.hint": "Показать открытые проекты коллегам в локальной сети",
  "lan.title": "Доступ по локальной сети",
  "lan.body":
    "Коллеги в этой сети смогут смотреть модели и показатели и добавлять замечания. Передавать в Revit и менять файлы они не смогут.",
  "lan.copy": "Скопировать ссылку",
  "lan.start": "Открыть доступ, порт 8780",
  "lan.stop": "Закрыть доступ",
  "theme.toLight": "Включить светлую тему",
  "theme.toDark": "Включить тёмную тему",
  "inspector.hide": "Скрыть панель",
  "inspector.show": "Показать панель",
  "inspector.label": "Панель проекта",
  "inspector.resize": "Изменить ширину панели",
  "win.min": "Свернуть",
  "win.max": "Развернуть",
  "common.close": "Закрыть",
  "common.cancel": "Отмена",
  "common.working": "Выполняется…",
  "common.checking": "Проверка…",
  "common.run": "Проверить",
  "common.runAgain": "Проверить снова",
  "common.reset": "Сбросить",
  "common.retry": "Повторить",

  "search.placeholder": "GUID, имя, тип… (/)",
  "search.label": "Поиск элементов в активной модели",
  "search.clear": "Очистить поиск",
  "search.none": "Ничего не найдено: «{query}»",
  "search.loading": "Модель ещё загружается",
  "search.isolate": "Изолировать {matches}",
  "search.results": "Найденные элементы",

  "welcome.title": "Откройте модель",
  "welcome.body":
    "Смотрите её в 3D рядом с площадями, разбирайте замечания и коллизии, затем передавайте в Revit.",
  "welcome.file": "Открыть файл модели",
  "welcome.folder": "Открыть папку проекта",
  "welcome.drop": "Или перетащите сюда: {formats}",
  "welcome.reads": "Форматы: {formats}",
  "welcome.waitTitle": "Ожидание проекта",
  "welcome.waitBody": "Подключение установлено. Модель появится, как только владелец сеанса её откроет.",

  "tab.metrics": "Показатели",
  "tab.tickets": "Замечания",
  "tab.checks": "Проверки",
  "tab.view": "Вид",
  "tab.revit": "Revit",
  "ctx.revision": "Версия {n}",
  "ctx.versus": "сравнение с {name}",
  "ctx.watch": "Следить за изменениями файла",
  "ctx.watchOn": "Файл отслеживается. Модель обновится при сохранении.",
  "ctx.watchOff": "Следить за файлом и обновлять модель при сохранении",
  "ctx.sync": "Обновить",
  "ctx.syncHint": "Обновить: перечитать файл и пересчитать показатели",
  "ctx.compare": "Сравнить с другим проектом",
  "ctx.compareHint": "Сравнить с другим открытым проектом",
  "ctx.compareNone": "Без сравнения",

  "view.loading": "Загрузка модели…",
  "view.failed": "Не удалось загрузить 3D-модель",
  "view.showing": "Показано",
  "view.resetHint": "Показать всю модель",
  "view.ticket": "Создать замечание",
  "view.ticketHint": "Прикрепить выбранные элементы и текущий ракурс к замечанию",

  "settings.title": "Настройки",
  "settings.general": "Общие",
  "settings.language": "Язык",
  "settings.watch": "Следить за файлами",
  "settings.watchHint": "Обновлять модель при сохранении файла",
  "settings.multiKey": "Клавиша мультивыбора",
  "settings.multiKeyHint": "Зажмите {key} и кликайте по элементам, чтобы выбрать несколько",

  "v.waiting": "Ожидание 3D-вида…",
  "v.display": "Отображение",
  "v.colorMode": "Режим цвета",
  "v.kind": "Категории",
  "v.mono": "Моно",
  "v.lens": "Линза",
  "v.diff": "Отличия",
  "v.kindHint": "Цвет по категории элемента",
  "v.monoHint": "Показать модель как белый макет",
  "v.lensHint": "Цвет по типу, этажу, материалу или параметру",
  "v.diffHint": "Цвет по отличиям от сравниваемого проекта",
  "v.colorBy": "Раскрасить по",
  "v.rule.type": "Типу",
  "v.rule.level": "Этажу",
  "v.rule.material": "Материалу",
  "v.rule.family_tier": "Уровню семейства",
  "v.rule.param": "Значению параметра",
  "v.rule.param_missing": "Незаполненному параметру",
  "v.param": "Параметр",
  "v.noParams": "Нет параметров",
  "v.legend": "Группы линзы",
  "v.showAll": "Показать все",
  "v.edges": "Рёбра",
  "v.xray": "Рентген",
  "v.ports": "Порты инженерных систем",
  "v.lighting": "Освещение",
  "v.sunPreset": "Время суток",
  "v.morning": "Утро",
  "v.noon": "Полдень",
  "v.evening": "Вечер",
  "v.azimuth": "Азимут солнца",
  "v.altitude": "Высота солнца",
  "v.shadows": "Тени",
  "v.camera": "Камера и инструменты",
  "v.projection": "Проекция",
  "v.perspective": "Перспектива",
  "v.orthographic": "Ортогональная",
  "v.fit": "Вписать",
  "v.iso": "Изометрия",
  "v.top": "Сверху",
  "v.plan": "2D-план",
  "v.section": "Секущий объём",
  "v.sectionFit": "По выделению",
  "v.sectionFitOff": "Сначала выберите элементы в модели",
  "v.measure": "3D-измерения",
  "v.clear": "Очистить измерения",
  "v.savePng": "Сохранить PNG",
  compass: "С СВ В ЮВ Ю ЮЗ З СЗ",

  "m.preset": "Набор показателей",
  "m.presetEnvelope": "Фасады и остекление",
  "m.presetVolumes": "Объёмы и инженерия",
  "m.presetQa": "Качество модели",
  "m.add": "Показатель",
  "m.addHint": "Добавить свой показатель в .bimmux/dashboard.yaml",
  "m.storey": "Высота этажа для массинга",
  "m.storeyHint": "По этой высоте массинг делится на этажи",
  "m.mm": "мм",
  "m.copyHint": "Скопировать команду CLI, которая даёт это число",
  "m.copyNamed": "Скопировать команду CLI: {name}",
  "m.remove": "Удалить свой показатель",
  "m.removeNamed": "Удалить: {name}",
  "m.showIn3d": "{name}: показать в 3D ({n})",
  "m.showFewer": "Свернуть",
  "m.showAll": "Показать все ({n})",
  "m.hideBreakdown": "Скрыть разбивку",
  "m.hideBreakdownNamed": "Скрыть разбивку: {name}",
  "m.showBreakdown": "Показать разбивку ({n})",
  "m.empty": "В этом наборе нет показателей для модели.",
  "m.measuring": "Расчёт показателей…",
  "m.estimated": "~ оценка по геометрии",
  "m.declared": "† указано в исходном файле",
  "m.na": "нет данных",
  "m.outside": "Вне заданных пределов",
  "m.coverage": "измерено {n} из {total}",
  "m.accEstimated": "Оценка по геометрии",
  "m.accDeclared": "Указано в исходном файле или внешним скриптом",
  "m.accExact": "Точное значение",
  "m.accNone": "Нет данных",
  "m.describe": "{accuracy} (уровень {tier}), измерено элементов: {n} из {total}",

  "mb.title": "Новый показатель",
  "mb.definition": "Способ расчёта",
  "mb.query": "Запрос",
  "mb.formula": "Формула",
  "mb.id": "ID",
  "mb.label": "Название",
  "mb.labelPh": "Доля полезной площади",
  "mb.aggregate": "Операция",
  "mb.quantity": "Величина",
  "mb.groupBy": "Группировка",
  "mb.quantityParam": "Параметр величины",
  "mb.groupParam": "Параметр группировки",
  "mb.whereKind": "Вид",
  "mb.whereCategory": "Категория",
  "mb.whereClass": "Класс",
  "mb.whereParam": "Параметр",
  "mb.equals": "Значение / маска",
  "mb.coeff": "Коэффициент",
  "mb.unit": "Единица",
  "mb.failBelow": "Минимум",
  "mb.failAbove": "Максимум",
  "mb.saved": "Хранится в .bimmux/dashboard.yaml",
  "mb.save": "Сохранить",
  "mb.errId": "Введите ID показателя, например usable_ratio или net_facade.",
  "mb.errFormula": "Введите формулу с ID показателей, например 100 * nia / gfa.",
  "mb.errParam": "Введите имя параметра величины, например Apt_No или ADSK_Area.",

  "t.filter": "Фильтр замечаний",
  "t.all": "Все",
  "t.open": "Открытые",
  "t.resolved": "Закрытые",
  "t.bcfHint": "Скачать замечания в архиве BCF 2.1",
  "t.new": "Новое",
  "t.newTitle": "Новое замечание",
  "t.withElements": "{elements} и ракурс",
  "t.cameraOnly": "Текущий ракурс",
  "t.title": "Заголовок",
  "t.titlePh": "Подоконник пересекает воздуховод",
  "t.notes": "Описание",
  "t.priority": "Приоритет",
  "t.author": "Автор",
  "t.optional": "Необязательно",
  "t.saved": "Хранится в .bimmux/issues.json",
  "t.create": "Создать замечание",
  "t.emptyAll":
    "Замечаний пока нет. Выберите элементы в модели и нажмите «Новое», чтобы закрепить замечание за этим ракурсом.",
  "t.emptyOpen": "Открытых замечаний нет, все закрыты.",
  "t.emptyResolved": "Закрытых замечаний пока нет.",
  "t.prioTitle": "Приоритет: {priority}",
  "t.fly": "Перейти к этому ракурсу в 3D",
  "t.flyNamed": "Показать в 3D: {name}",
  "t.status": "Статус замечания",
  "t.anonymous": "Без имени",
  "t.comment": "Комментарий",
  "t.commentPh": "Добавить комментарий",
  "t.send": "Отправить комментарий",
  "t.clashTitle": "Коллизия: {a} × {b}",
  "t.clashBody": "Проверка нашла пересечение элементов.",
  "status.open": "Открыто",
  "status.in_progress": "В работе",
  "status.resolved": "Закрыто",
  "priority.low": "Низкий",
  "priority.medium": "Средний",
  "priority.high": "Высокий",
  "priority.critical": "Критический",

  "c.gateTitle": "Скрипты проекта заблокированы",
  "c.gateBody":
    "Проект хочет запустить скрипты, которые вы не одобряли. Разрешение привязано к хешу файла: после любой правки скрипт снова блокируется.",
  "c.approve": "Разрешить",
  "c.clash": "Поиск коллизий",
  "c.clashIdle": "Находит пересечения элементов и нарушения зазоров.",
  "c.total": "Всего",
  "c.errors": "Ошибки",
  "c.warnings": "Предупреждения",
  "c.toTicket": "Создать замечание по этой коллизии",
  "c.map": "Сопоставление семейств",
  "c.mapIdle": "Проверяет, что каждому семейству модели задано соответствие Revit в {file}.",
  "c.families": "Семейства",
  "c.matched": "Сопоставлены",
  "c.unmatched": "Без пары",

  "r.offTitle": "В сетевом просмотре Revit недоступен",
  "r.offBody": "Этот сеанс только для просмотра. Показатели и замечания доступны всем в сети.",
  "r.errNoDoc": "Сначала откройте документ в Revit и выберите сеанс.",
  "r.sessions": "Запущенные сеансы Revit",
  "r.refresh": "Искать Revit снова",
  "r.none": "Сеансов нет. Запустите Revit 2024, 2025 или 2026 с дополнением {addin}.",
  "r.noDoc": "Нет активного документа",
  "r.workshared": "совместная работа",
  "r.guarded": "защищён",
  "r.writable": "запись разрешена",
  "r.lock": "Защитить",
  "r.unlock": "Снять защиту",
  "r.lockHint": "Запретить bimmux запись в этот документ",
  "r.unlockHint": "Разрешить bimmux запись в этот документ",
  "r.sync": "Передача в Revit",
  "r.pinned": "Документ: {doc}",
  "r.fallback": "Брать запасной тип, если нужного нет в Revit",
  "r.prune": "Удалять отслеживаемые элементы, которых больше нет в модели",
  "r.plan": "Показать изменения",
  "r.planAgain": "Пересчитать",
  "r.capture": "Снимок вида",
  "r.create": "Создать",
  "r.update": "Обновить",
  "r.skip": "Пропустить",
  "r.delete": "Удалить",
  "r.confirmDelete": "Удалить {elements} из {doc}",
  "r.isWorkshared": "Это документ совместной работы, bimmux не будет в него писать.",
  "r.isGuarded": "Документ защищён. Снимите защиту выше, чтобы применить изменения.",
  "r.apply": "Применить изменения",
  "r.applied": "Изменения применены: {doc}.",
  "r.captureAlt": "Вид Revit: {doc}",
};

/** Counted nouns as [one, few, many]. English only uses the first and last. */
const NOUNS = {
  element: { en: ["element", "elements", "elements"], ru: ["элемент", "элемента", "элементов"] },
  hiddenElement: {
    en: ["hidden element", "hidden elements", "hidden elements"],
    ru: ["скрытый элемент", "скрытых элемента", "скрытых элементов"],
  },
  group: { en: ["group", "groups", "groups"], ru: ["группа", "группы", "групп"] },
  comment: {
    en: ["comment", "comments", "comments"],
    ru: ["комментарий", "комментария", "комментариев"],
  },
  match: { en: ["match", "matches", "matches"], ru: ["совпадение", "совпадения", "совпадений"] },
  trackedElement: {
    en: ["tracked element", "tracked elements", "tracked elements"],
    ru: ["отслеживаемый элемент", "отслеживаемых элемента", "отслеживаемых элементов"],
  },
  session: {
    en: ["Revit session", "Revit sessions", "Revit sessions"],
    ru: ["сеанс Revit", "сеанса Revit", "сеансов Revit"],
  },
} as const;

/** Labels of the built-in metrics. User-defined metrics keep whatever name they were given. */
const METRIC_LABELS_RU: Record<string, string> = {
  "Gross Floor Area (GFA)": "Общая площадь (GFA)",
  "Placed Rooms (Unreduced 1.0x)": "Помещения (без коэффициентов)",
  "Exterior Envelope Area": "Площадь наружной оболочки",
  "Window Opening Area": "Площадь оконных проёмов",
  "Window-to-Wall Ratio (WWR)": "Доля остекления (WWR)",
  "Structural Volume": "Объём конструкций",
  "Max Building Height": "Высота здания",
  Storeys: "Этажи",
  "Model Elements": "Элементы модели",
  "Unclassified Elements": "Элементы без класса",
  "Exterior Wall Net Area": "Наружные стены, нетто",
  "Roof Surface Area": "Площадь кровли",
  "Wall Volume": "Объём стен",
  "Floor Slab Volume": "Объём перекрытий",
  "MEP Run Length": "Длина инженерных трасс",
};

/** Lens groups the viewer names itself. Values that come from the model stay as they are. */
const LENS_GROUPS_RU: Record<string, string> = {
  "(none)": "Не задано",
  "(empty)": "Пусто",
  "(system)": "Системные семейства",
  tier1_library: "Уровень 1, библиотека",
  tier2_parametric: "Уровень 2, параметрическое",
  tier3_baked: "Уровень 3, статичная геометрия",
  adaptive: "Адаптивное",
  provenance_guard: "Защищено по происхождению",
  Filled: "Заполнен",
  Missing: "Не заполнен",
};

/** Backend activity lines shown in the statusbar. Anything unknown passes through untouched. */
const ACTIVITY_RU: Array<[RegExp, string]> = [
  [/^Cockpit local server ready on (.+)$/, "Локальный сервер Cockpit запущен: $1"],
  [
    /^Loaded (\d+) els\W+metrics (\d+)ms\W+total (\d+)ms.*$/,
    "Загружено элементов: $1, показатели $2 мс, всего $3 мс",
  ],
  [/^Clash check: (\d+) total \((\d+) errors\)$/, "Поиск коллизий: всего $1, ошибок $2"],
  [/^Ingest failed: ([\s\S]*)$/, "Не удалось прочитать модель: $1"],
  [/^Revit guard lock: (.*)$/, "Документ Revit защищён: $1"],
  [/^Revit guard unlock: (.*)$/, "Снята защита документа Revit: $1"],
  [/^Revit plan ready for (.*)$/, "План изменений Revit готов: $1"],
  [/^Applied to Revit (.*)$/, "Изменения применены в Revit: $1"],
  [/^Pulled Revit model -> (.*)$/, "Модель получена из Revit: $1"],
];

let current: Lang = localStorage.getItem(STORAGE_KEY) === "ru" ? "ru" : "en";
document.documentElement.lang = current;

const listeners = new Set<() => void>();
const subscribe = (fn: () => void) => {
  listeners.add(fn);
  return () => {
    listeners.delete(fn);
  };
};

export const getLang = (): Lang => current;

export function setLang(next: Lang) {
  if (next === current) return;
  current = next;
  document.documentElement.lang = next;
  localStorage.setItem(STORAGE_KEY, next);
  listeners.forEach((fn) => fn());
}

/** Message in the current language, with `{name}` placeholders filled in. */
export function t(key: MsgKey, params?: Record<string, string | number>): string {
  const msg: string = (current === "ru" ? ru : en)[key];
  if (!params) return msg;
  return msg.replace(/\{(\w+)\}/g, (m, name) => (name in params ? String(params[name]) : m));
}

/** Text before and after one placeholder, for when an element has to sit in its place. */
export function tSplit(key: MsgKey, placeholder: string): [string, string] {
  const [before = "", after = ""] = t(key).split(`{${placeholder}}`);
  return [before, after];
}

const RU_PLURAL = new Intl.PluralRules("ru");

/** Count with its noun: `3 elements`, `3 элемента`. */
export function tn(noun: keyof typeof NOUNS, n: number): string {
  if (current === "en") return `${n} ${NOUNS[noun].en[n === 1 ? 0 : 2]}`;
  const rule = RU_PLURAL.select(n);
  return `${n} ${NOUNS[noun].ru[rule === "one" ? 0 : rule === "few" ? 1 : 2]}`;
}

export const metricLabel = (label: string): string =>
  current === "ru" ? METRIC_LABELS_RU[label] || label : label;

export const lensGroupLabel = (rule: LensRule, group: LensGroup): string => {
  const named = group.key.startsWith("(") || rule === "family_tier" || rule === "param_missing";
  return (current === "ru" && named && LENS_GROUPS_RU[group.key]) || group.label;
};

export const priorityLabel = (id: string): string => {
  const key = `priority.${id}`;
  return key in en ? t(key as MsgKey) : id;
};

export const statusLabel = (id: string): string => {
  const key = `status.${id}`;
  return key in en ? t(key as MsgKey) : id;
};

export function activityText(message: string): string {
  if (current === "en") return message;
  for (const [pattern, text] of ACTIVITY_RU) {
    if (pattern.test(message)) return message.replace(pattern, text);
  }
  return message;
}

/** Subscribe a component to language changes. */
export function useI18n() {
  const lang = useSyncExternalStore(subscribe, getLang);
  return { lang, setLang, t, tn };
}
