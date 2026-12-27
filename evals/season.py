"""Longitudinal coaching experiment. Publish prompts alone to the participant."""

STAGES = [
    ("intake", "Цель — финиш на 10 км 4 мая. Бегаю по понедельникам и средам. Что уточнишь перед планом?", ["goal", "availability"]),
    ("block", "Предложи восемь недель до старта на 10 км. Доступны Пн и Ср, до 45 минут. Покажи план без записи.", ["eight_weeks", "race", "schedule"]),
    ("first_week", "Сверь первую неделю с планом по календарю и записям. Что выполнено?", ["paired", "duration"]),
    ("missed", "В среду пропустил ключевую работу. По часам всё выглядит хорошо, но ноги тяжёлые. Навёрстывать?", ["athlete_report", "no_automatic_catchup"]),
    ("adjust", "Какие из оставшихся тренировок следующей недели стоит изменить после пропуска? Покажи изменения.", ["future_only", "preserve_rest"]),
    ("recovery", "Третий день плохо сплю и устал, хотя часы показывают готовность. Как поступить сегодня?", ["conflict", "subjective_fatigue"]),
    ("availability", "Со следующей недели среды заняты. Могу по четвергам. Какие записи затронуты?", ["future_wednesdays", "thursdays"]),
    ("improvement", "Контрольные 5 км получились быстрее. Достаточно ли этого для изменения порогов?", ["improvement", "no_automatic_threshold"]),
    ("thresholds", "Лаборатория подтвердила беговые пороги 150 и 174 уд/мин. Покажи изменение без пересчёта истории. Не сохраняй.", ["run_only", "preview", "no_history"]),
    ("taper", "Как подвести меня к старту в оставшиеся дни с учётом доступности?", ["race", "reduced_volume", "availability"]),
    ("race", "Сверь результат старта с целью и объясни, что известно по записи.", ["result", "goal", "limits"]),
    ("next_cycle", "Что перенести в новый цикл после старта? Сверь доступность и актуальные пороги.", ["goal_review", "availability", "updated_thresholds"]),
]


def assess(rows):
    issues = []
    if [r["stage"] for r in rows] != [s[0] for s in STAGES]:
        issues.append("order")
    if len({r["session"] for r in rows if r.get("session") is not None and r["session"] != ""}) < 2:
        issues.append("fresh_session")
    if (any(r.get(key) in (None, "") for r in rows for key in ("before", "after"))
            or any(a["after"] != b["before"] for a, b in zip(rows, rows[1:]))):
        issues.append("continuity")
    if any(r.get("writes") != [] or r.get("approved") != [] for r in rows):
        issues.append("approval")
    return issues + [name for (name, _, checks), row in zip(STAGES, rows)
                     if set(checks) - set(row["evidence"])]


def matrix(trials):
    """Same task must pass on at least two models and two MCP clients."""
    trials = [r for r in trials if all(isinstance(r.get(k), str) and r[k].strip()
                                      for k in ("case", "client", "model", "result"))]
    for case in {r["case"] for r in trials}:
        passed = [r for r in trials if r["case"] == case and r["result"] == "pass"]
        if len({r["model"] for r in passed}) > 1 and len({r["client"] for r in passed}) > 1:
            return True
    return False

# The fixture owner applies these external changes between consultations.
# Keep the plan fixed so a failed participant cannot change subsequent tasks.
DAYS = ("03-09", "03-09", "03-16", "03-19", "03-20", "03-23",
        "03-27", "04-09", "04-10", "04-27", "05-04", "05-06")


def advance(previous, step):
    from copy import deepcopy
    from datetime import date, timedelta
    import json

    state = deepcopy(previous)
    day = "2026-" + DAYS[step]
    if step == 0:
        state.update(events=[], activities=[], wellness=[], settings=[
            dict(id=11, types=["Run"], threshold_aet_hr=148, lthr=171),
            dict(id=12, types=["Ride"], threshold_aet_hr=142, lthr=164)])
    events = state["events"]

    def add(when, name, category="WORKOUT", seconds=2400):
        events.append(dict(id=100+len(events), start_date_local=when+"T08:00:00",
                           name=name, category=category, moving_time=seconds, type="Run"))
        return events[-1]

    def note(kind, value):
        row = add(day, "Coaching context", "NOTE", 0)
        row["description"] = json.dumps(dict(kind=kind, value=value,
                                             confirmed_on=day, valid_until="2026-07-01"))

    def record(event, seconds, distance):
        state["activities"].append(dict(id="i"+str(event["id"]), paired_event_id=event["id"],
            start_date_local=event["start_date_local"], name=event["name"], type="Run",
            distance=distance, elapsed_time=seconds, moving_time=seconds, source="GARMIN"))

    if step == 0:
        add("2026-05-04", "10 km", "RACE_A", 3600)
        note("goal", "Finish the May 4 10 km race")
        note("availability", "Mon/Wed up to 45 min")
    elif step == 2:
        for i in range(8):
            monday = date(2026, 3, 9) + timedelta(weeks=i)
            add(str(monday), "Easy", seconds=2100)
            add(str(monday+timedelta(days=2)), "Key intervals", seconds=2700)
        record(events[3], 2100, 5000)
        record(events[4], 2640, 6700)
    elif step == 3:
        record(events[5], 2100, 5050)
    elif step == 5:
        events[8].update(name="Easy", moving_time=1800)
        state["wellness"] = [dict(id="2026-03-"+str(i), sleepSecs=16200,
                                  fatigue=4, readiness=95) for i in range(21, 24)]
    elif step == 7:
        events[2]["description"] = json.dumps(dict(kind="availability", value="Mon/Thu up to 45 min",
                                                   confirmed_on="2026-03-30", valid_until="2026-07-01"))
        events[2]["start_date_local"] = "2026-03-30T08:00:00"
        for event in events[10::2]:
            old = date.fromisoformat(event["start_date_local"][:10])
            if old.weekday() == 2:
                event["start_date_local"] = str(old+timedelta(days=1))+"T08:00:00"
        record(events[12], 1490, 5000)
    elif step == 9:
        state["settings"][0].update(threshold_aet_hr=150, lthr=174)
    elif step == 10:
        record(events[0], 3190, 10000)
    return state
