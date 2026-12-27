// SPDX-License-Identifier: AGPL-3.0-only

use super::*;

const SCHEDULE: &str = "/app/api/schedule";
const HALL: &str = "/app/api/displays/hall";
const WINDOW: &str = "/app/api/displays/window";
const LUNCH: &str = "https://menu.example.test/lunch";
const USUAL: &str = "https://menu.example.test/usual";
const OTHER: &str = "https://menu.example.test/other";

/// A Monday, far enough ahead for its slots never to run during a test.
const MONDAY: &str = "2045-01-02";

struct Restaurant {
    bench: Bench,
    lunch: String,
}

impl Restaurant {
    /// `hall` shows its usual page, `window` is a browser.
    async fn new() -> Self {
        let bench = Bench::with(true, with_reader);
        bench.add_remote_display();
        let workspace = bench.app.accounts.origin_workspace().unwrap();
        bench
            .database()
            .execute_batch(&format!(
                "INSERT INTO displays (id,agent_url,agent_fingerprint,display_id,label,ticket,
                    state,workspace_id,transport,protocol_major,capabilities)
                 VALUES ('window','','','web','Vitrine','ticket-window','paired','{workspace}',
                    'web',1,'[\"content.navigate\"]');
                 UPDATE displays SET url='{USUAL}';"
            ))
            .unwrap();
        let schedules = &bench.app.schedules;
        let lunch = schedules
            .add_page(&workspace, "Menu du midi", LUNCH)
            .unwrap();
        Self {
            bench,
            lunch: lunch.id,
        }
    }

    async fn post(&self, path: &str, fields: &str) -> Reply {
        let form = format!("csrf={CSRF}&{fields}");
        let headers = [self.bench.session(), JSON];
        self.bench.post(path, &form, &headers).await
    }

    async fn accepted(&self, path: &str, fields: &str) -> String {
        let reply = self.post(path, fields).await;
        assert_eq!(reply.status, 200, "{path} {fields} {}", reply.body);
        reply.json()["message"].as_str().unwrap().to_owned()
    }

    async fn read(&self, query: &str) -> Value {
        let path = format!("{SCHEDULE}?{query}");
        self.bench.get(&path, &[self.bench.session()]).await.json()
    }

    async fn hall(&self, query: &str) -> Value {
        self.read(&format!("display=hall&{query}")).await["displays"][0].take()
    }

    /// What the browser shows now.
    async fn window(&self) -> Value {
        self.read("display=window").await["displays"][0]["now"].take()
    }
}

#[tokio::test]
async fn a_display_without_a_schedule_shows_its_usual_page() {
    let restaurant = Restaurant::new().await;
    let body = restaurant.read("").await;
    assert_eq!(body["time_zone"], "UTC");
    assert_eq!(
        body["now"].as_str().unwrap().len(),
        "2045-01-02T11:30".len()
    );
    let displays = body["displays"].as_array().unwrap().iter();
    let ids: Vec<_> = displays.map(|display| display["id"].clone()).collect();
    assert_eq!(ids, ["hall", "window"]);
    let usual = json!({ "id": null, "url": USUAL });
    assert_eq!(
        body["displays"][0],
        json!({
            "id": "hall",
            "switches_off": true,
            "usual": usual,
            "now": {
                "page": usual, "off": false, "source": "usual", "slot": null, "until": null,
                "then": null,
            },
            "slots": [],
            "runs": [],
            "refreshes": [],
        })
    );
}

#[tokio::test]
async fn a_week_is_filled_from_the_console() {
    let restaurant = Restaurant::new().await;
    let lunch = &restaurant.lunch;
    let message = restaurant
        .accepted(
            &format!("{HALL}/slots"),
            &format!("page={lunch}&weekdays=3,1&first={MONDAY}&last=&start=11:30&end=14:30"),
        )
        .await;
    assert_eq!(message, "Le créneau est ajouté sur « Hall ».");
    restaurant
        .accepted(
            &format!("{HALL}/slots"),
            "page=&weekdays=&first=2045-01-04&start=12:00&end=13:00",
        )
        .await;
    restaurant
        .accepted(
            &format!("{HALL}/refreshes"),
            &format!("weekdays=2&first={MONDAY}&time=09:00"),
        )
        .await;

    let mut hall = restaurant.hall(&format!("from={MONDAY}&days=7")).await;
    let mut slots = hall["slots"].take();
    let (weekly, once) = (slots[0]["id"].take(), slots[1]["id"].take());
    assert_eq!(
        slots,
        json!([
            {
                "id": null, "page": lunch, "weekdays": [1, 3], "first": MONDAY, "last": null,
                "start": "11:30", "end": "14:30", "off": false, "pages": [],
            },
            {
                "id": null, "page": null, "weekdays": [], "first": "2045-01-04",
                "last": "2045-01-04", "start": "12:00", "end": "13:00", "off": false,
                "pages": [],
            },
        ])
    );
    let run = |slot: &Value, start: &str, end: &str| {
        json!({
            "slot": slot, "start": format!("2045-01-{start}"), "end": format!("2045-01-{end}"),
        })
    };
    assert_eq!(
        hall["runs"],
        json!([
            run(&weekly, "02T11:30", "02T14:30"),
            run(&weekly, "04T11:30", "04T12:00"),
            run(&once, "04T12:00", "04T13:00"),
            run(&weekly, "04T13:00", "04T14:30"),
        ])
    );
    let refresh = hall["refreshes"][0]["id"].take();
    assert_eq!(
        hall["refreshes"],
        json!([{
            "id": null, "weekdays": [2], "first": MONDAY, "last": null, "time": "09:00",
            "at": ["2045-01-03T09:00"],
        }])
    );
    assert_eq!(hall["now"]["until"], "2045-01-02T11:30");
    assert_eq!(hall["now"]["then"], json!({ "id": lunch, "url": LUNCH }));

    for (list, id) in [("slots", weekly), ("slots", once), ("refreshes", refresh)] {
        let path = format!("{HALL}/{list}/{}/delete", id.as_str().unwrap());
        restaurant.accepted(&path, "").await;
        let again = restaurant.post(&path, "").await;
        assert_eq!(
            (again.status, again.json()["error"].clone()),
            (404, json!("unknown_slot"))
        );
    }
    let hall = restaurant.hall(&format!("from={MONDAY}&days=7")).await;
    assert_eq!(
        (&hall["slots"], &hall["refreshes"]),
        (&json!([]), &json!([]))
    );
}

#[tokio::test]
async fn a_conflict_says_what_each_slot_could_keep() {
    let restaurant = Restaurant::new().await;
    let slots = format!("{HALL}/slots");
    let lunch = &restaurant.lunch;
    let week = format!("weekdays=1,2,3,4,5&first={MONDAY}&start=11:30&end=14:30");
    restaurant
        .accepted(&slots, &format!("page={lunch}&{week}"))
        .await;
    let old = restaurant.hall("").await["slots"][0].take();

    let snack = format!("page=&weekdays=3&first={MONDAY}&start=14:00&end=17:30");
    let refused = restaurant.post(&slots, &snack).await;
    assert_eq!(refused.status, 409);
    assert_eq!(
        refused.json(),
        json!({
            "error": "slot_conflict",
            "message": "Un autre créneau est déjà prévu à ce moment-là.",
            "place": "display:hall",
            "conflict": {
                "slot": old,
                "start": "2045-01-04T14:00",
                "end": "2045-01-04T14:30",
                "move_to": ["14:30", "17:30"],
                "before": true,
                "after": false,
            },
        })
    );
    let old = old["id"].as_str().unwrap();
    restaurant
        .accepted(&slots, &format!("{snack}&giving_way={old}"))
        .await;
    let runs = restaurant.hall("from=2045-01-04").await["runs"].take();
    let runs = runs.as_array().unwrap().iter();
    let hours: Vec<_> = runs
        .map(|run| [run["start"].clone(), run["end"].clone()])
        .collect();
    assert_eq!(
        hours,
        [
            [json!("2045-01-04T11:30"), json!("2045-01-04T14:00")],
            [json!("2045-01-04T14:00"), json!("2045-01-04T17:30")],
        ]
    );
}

#[tokio::test]
async fn several_slots_can_make_room_for_a_new_one() {
    let restaurant = Restaurant::new().await;
    let slots = format!("{HALL}/slots");
    let slot =
        |start: &str, end: &str| format!("page=&weekdays=1&first={MONDAY}&start={start}&end={end}");
    restaurant.accepted(&slots, &slot("11:00", "13:00")).await;
    restaurant.accepted(&slots, &slot("14:00", "16:00")).await;
    let mut giving_way = Vec::new();
    for _ in 0..2 {
        let fields = format!(
            "{}&giving_way={}",
            slot("12:00", "15:00"),
            giving_way.join(",")
        );
        let refused = restaurant.post(&slots, &fields).await.json();
        let id = refused["conflict"]["slot"]["id"].as_str().unwrap();
        giving_way.push(id.to_owned());
    }
    let fields = format!(
        "{}&giving_way={}",
        slot("12:00", "15:00"),
        giving_way.join(",")
    );
    restaurant.accepted(&slots, &fields).await;
    let runs = restaurant.hall(&format!("from={MONDAY}")).await["runs"].take();
    let starts: Vec<_> = runs
        .as_array()
        .unwrap()
        .iter()
        .map(|run| &run["start"])
        .collect();
    assert_eq!(
        starts,
        ["2045-01-02T11:00", "2045-01-02T12:00", "2045-01-02T15:00"]
    );
}

#[tokio::test]
async fn a_repeated_slot_is_changed_and_removed_for_some_of_its_days() {
    let restaurant = Restaurant::new().await;
    let slots = format!("{HALL}/slots");
    let lunch = &restaurant.lunch;
    let week = format!("weekdays=1,2,3,4,5&first={MONDAY}&start=11:30&end=14:30");
    restaurant
        .accepted(&slots, &format!("page={lunch}&{week}"))
        .await;
    let id = restaurant.hall("").await["slots"][0]["id"].take();
    let slot = format!("{slots}/{}", id.as_str().unwrap());
    let hours = async || {
        let runs = restaurant.hall(&format!("from={MONDAY}&days=7")).await["runs"].take();
        let part = |run: &Value| {
            let [start, end] = ["start", "end"].map(|key| run[key].as_str().unwrap().to_owned());
            format!("{} {}-{}", &start[8..10], &start[11..], &end[11..])
        };
        let runs: Vec<_> = runs.as_array().unwrap().iter().map(part).collect();
        runs.join(", ")
    };

    let message = restaurant
        .accepted(
            &slot,
            &format!("reach=day&page={lunch}&weekdays=&first=2045-01-03&start=11:30&end=15:00"),
        )
        .await;
    assert_eq!(message, "Le créneau de « Hall » est modifié.");
    restaurant
        .accepted(
            &slot,
            &format!(
                "reach=following&page={lunch}&weekdays=3,4,5&first=2045-01-04&start=12:00&end=14:00"
            ),
        )
        .await;
    assert_eq!(
        hours().await,
        "02 11:30-14:30, 03 11:30-15:00, 04 12:00-14:00, 05 12:00-14:00, 06 12:00-14:00"
    );

    let hall = restaurant.hall("").await;
    let last = hall["slots"].as_array().unwrap().last().unwrap();
    let following = format!("{slots}/{}", last["id"].as_str().unwrap());
    let delete = format!("{following}/delete");
    restaurant
        .accepted(&delete, "reach=day&first=2045-01-05")
        .await;
    restaurant
        .accepted(&delete, "reach=following&first=2045-01-06")
        .await;
    assert_eq!(
        hours().await,
        "02 11:30-14:30, 03 11:30-15:00, 04 12:00-14:00, 05 12:00-14:00"
    );
    let runs = restaurant.hall("from=2045-01-05").await;
    let hidden = runs["runs"][0]["slot"].as_str().unwrap();
    let hidden = runs["slots"]
        .as_array()
        .unwrap()
        .iter()
        .find(|slot| slot["id"] == hidden);
    assert_eq!(hidden.unwrap()["page"], Value::Null);

    for (path, fields, status, error) in [
        (
            &slot,
            "reach=day&page=&weekdays=&first=2020-01-01&start=11:30&end=15:00",
            422,
            "past_days",
        ),
        (
            &slot,
            "reach=following&page=&weekdays=1&first=2020-01-01&start=11:30&end=15:00",
            422,
            "past_days",
        ),
        (
            &delete,
            "reach=following&first=2020-01-01",
            422,
            "past_days",
        ),
        (&delete, "reach=day&first=", 422, "invalid_days"),
        (
            &delete,
            "reach=sometimes&first=2045-01-06",
            422,
            "invalid_days",
        ),
        (
            &delete,
            "reach=following&first=9999-12-31",
            422,
            "too_far_days",
        ),
        // A Sunday, when it does not run.
        (&delete, "reach=day&first=2045-01-08", 404, "unknown_slot"),
    ] {
        let refused = restaurant.post(path, fields).await;
        assert_eq!(refused.json()["error"], error, "{fields}");
        assert_eq!(refused.status, status, "{fields}");
    }
    restaurant.accepted(&delete, "").await;
    assert_eq!(restaurant.post(&delete, "").await.status, 404);
    let refresh = format!("{HALL}/refreshes/any");
    assert_eq!(restaurant.post(&refresh, "").await.status, 404);
}

#[tokio::test]
async fn a_week_is_copied_after_showing_what_it_replaces() {
    let restaurant = Restaurant::new().await;
    let lunch = &restaurant.lunch;
    let slots = format!("{HALL}/slots");
    restaurant
        .accepted(
            &slots,
            &format!("page={lunch}&weekdays=1,2&first={MONDAY}&start=11:30&end=14:30"),
        )
        .await;
    restaurant
        .accepted(
            &slots,
            &format!("page={lunch}&weekdays=&first=2045-01-06&start=18:00&end=20:00"),
        )
        .await;
    restaurant
        .accepted(
            &format!("{HALL}/refreshes"),
            &format!("weekdays=1&first={MONDAY}&time=09:00"),
        )
        .await;
    restaurant
        .accepted(
            &format!("{WINDOW}/slots"),
            &format!("page=&weekdays=3&first={MONDAY}&start=12:00&end=13:00"),
        )
        .await;

    let copy = format!("{HALL}/copy");
    let read = async || {
        let path = format!("{copy}?from=2045-01-05");
        let session = [restaurant.bench.session()];
        restaurant.bench.get(&path, &session).await.json()
    };
    let shown = read().await;
    // From the Monday of that week.
    assert_eq!(shown["first"], MONDAY);
    assert_eq!(shown["program"]["slots"].as_array().unwrap().len(), 2);
    assert_eq!(shown["program"]["refreshes"][0]["time"], "09:00");
    let next = &shown["next_week"];
    assert_eq!(next["slots"][0]["first"], "2045-01-13");
    assert_eq!(next["slots"][0]["page"], *lunch);
    assert_eq!(next["refreshes"], json!([]));
    let window = &shown["displays"][0];
    assert_eq!(shown["displays"].as_array().unwrap().len(), 1);
    assert_eq!(
        (&window["id"], &window["showable"]),
        (&json!("window"), &json!(true))
    );
    let lost = window["replaced"]["slots"][0]["id"].as_str().unwrap();

    let twice = format!("first=2045-01-05&displays=window,window&replaced={lost}");
    let refused = restaurant.post(&copy, &twice).await;
    assert_eq!(
        (refused.status, refused.json()["error"].clone()),
        (404, json!("unknown_display"))
    );
    let fields = format!("first=2045-01-05&displays=window&replaced={lost}");
    let refused = restaurant
        .post(&copy, "first=2045-01-05&displays=window&replaced=")
        .await;
    assert_eq!(
        (refused.status, refused.json()["error"].clone()),
        (409, json!("schedule_changed"))
    );
    let message = restaurant.accepted(&copy, &fields).await;
    assert_eq!(
        message,
        "Le programme de « Hall » est copié sur « Vitrine »."
    );
    let query = format!("display=window&from={MONDAY}&days=7");
    let window = restaurant.read(&query).await["displays"][0].take();
    let starts: Vec<_> = window["runs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|run| run["start"].as_str().unwrap()[5..].to_owned())
        .collect();
    assert_eq!(starts, ["01-02T11:30", "01-03T11:30", "01-06T18:00"]);

    let message = restaurant.accepted(&copy, "first=2045-01-05").await;
    assert_eq!(
        message,
        "Les créneaux d’un seul jour de « Hall » sont copiés vers la semaine suivante."
    );
    assert_eq!(read().await["next_week"]["slots"], json!([]));
    let hall = restaurant.hall("from=2045-01-13").await;
    assert_eq!(hall["runs"][0]["start"], "2045-01-13T18:00");
}

#[tokio::test]
async fn several_pages_take_turns_in_a_slot() {
    let restaurant = Restaurant::new().await;
    let workspace = restaurant.bench.app.accounts.origin_workspace().unwrap();
    let schedules = &restaurant.bench.app.schedules;
    let evening = schedules
        .add_page(&workspace, "Menu du soir", OTHER)
        .unwrap();
    let (lunch, evening) = (&restaurant.lunch, &evening.id);
    let slots = format!("{HALL}/slots");
    let noon = format!("action=rotation&weekdays=1&first={MONDAY}&start=11:30&end=14:30");
    for pages in [
        String::new(),
        format!("{lunch}:30"),
        format!("{lunch}:30,{evening}:9"),
        format!("{lunch}:30,{evening}:3601"),
        format!("{lunch}:30,{evening}"),
        format!("{lunch}:30,{evening}:x"),
        vec![format!("{lunch}:30"); 21].join(","),
    ] {
        let refused = restaurant
            .post(&slots, &format!("{noon}&pages={pages}"))
            .await;
        assert_eq!(
            (refused.status, refused.json()["error"].clone()),
            (422, json!("rotation_invalid")),
            "{pages}"
        );
    }
    let pages = format!("{noon}&pages={lunch}:30,{evening}:15");
    restaurant.accepted(&slots, &pages).await;
    let slot = restaurant.hall("").await["slots"][0].take();
    assert_eq!(slot["page"], Value::Null);
    assert_eq!(
        slot["pages"],
        json!([
            { "page": lunch, "seconds": 30 },
            { "page": evening, "seconds": 15 },
        ])
    );

    // A browser only shows secure pages, whatever their turn.
    let plain = "http://menu.example.test/plain";
    let plain = schedules.add_page(&workspace, "Menu local", plain).unwrap();
    let pages = format!("{noon}&pages={lunch}:30,{}:15", plain.id);
    let refused = restaurant.post(&format!("{WINDOW}/slots"), &pages).await;
    assert_eq!(refused.status, 422);
    restaurant
        .accepted(
            &slots.replace("hall", "window"),
            &format!("{noon}&pages={lunch}:30,{evening}:15"),
        )
        .await;
}

/// The page of the moment would be over before the console reads it again.
#[tokio::test]
async fn a_display_says_that_its_pages_take_turns() {
    let restaurant = Restaurant::new().await;
    let lunch = &restaurant.lunch;
    // Every day from now on: they take turns as this test runs.
    let always = format!(
        "action=rotation&pages={lunch}:30,{lunch}:15&weekdays=1,2,3,4,5,6,7&first=2020-01-01&start=00:00&end=00:00"
    );
    restaurant.accepted(&format!("{HALL}/slots"), &always).await;
    let turns = json!({ "id": null, "url": "", "turns": 2 });
    let now = restaurant.hall("").await["now"].take();
    assert_eq!((&now["page"], &now["then"]), (&turns, &turns));

    let sql = format!("UPDATE displays SET url = '{OTHER}' WHERE id = 'hall'");
    restaurant.bench.database().execute(&sql, []).unwrap();
    let workspace = restaurant.bench.app.accounts.origin_workspace().unwrap();
    let hall = Screen {
        workspace,
        id: "hall".into(),
    };
    let schedules = &restaurant.bench.app.schedules;
    schedules
        .page_chosen(&hall, jiff::Timestamp::now())
        .unwrap();
    let now = restaurant.hall("").await["now"].take();
    assert_eq!(now["source"], "manual");
    assert_eq!(now["page"], json!({ "id": null, "url": OTHER }));
    assert_eq!(now["then"], turns);
}

#[tokio::test]
async fn a_display_someone_switched_off_does_not_tell_when_it_comes_back() {
    let restaurant = Restaurant::new().await;
    let lunch = &restaurant.lunch;
    let later = format!("page={lunch}&weekdays=1&first={MONDAY}&start=11:30&end=14:30");
    restaurant.accepted(&format!("{HALL}/slots"), &later).await;
    let database = restaurant.bench.database();
    database
        .execute("UPDATE displays SET power='off' WHERE id='hall'", [])
        .unwrap();
    assert_eq!(
        restaurant.hall("").await["now"],
        json!({
            "page": { "id": null, "url": USUAL },
            "off": true,
            "source": "manual",
            "slot": null,
            "until": null,
            "then": null,
        })
    );
}

#[tokio::test]
async fn a_display_is_switched_off_by_its_schedule_if_it_can_be() {
    let restaurant = Restaurant::new().await;
    let night = format!("action=off&weekdays=1&first={MONDAY}&start=23:00&end=07:00");
    let slots = format!("{HALL}/slots");
    restaurant.accepted(&slots, &night).await;
    // Every day from now on: it is off as this test runs.
    let always = "action=off&weekdays=1,2,3,4,5,6,7&first=2020-01-01&start=00:00&end=00:00";
    let refused = restaurant.post(&slots, always).await.json();
    assert_eq!(refused["conflict"]["slot"]["off"], true);
    let slot = refused["conflict"]["slot"]["id"].as_str().unwrap();
    let change = format!("{slots}/{slot}");
    restaurant.accepted(&change, always).await;
    let hall = restaurant.hall("").await;
    assert_eq!(hall["slots"][0]["off"], true);
    assert_eq!(hall["slots"][0]["page"], Value::Null);
    let now = &hall["now"];
    assert_eq!(
        (&now["off"], &now["source"]),
        (&json!(true), &json!("slot"))
    );
    assert_eq!(now["page"], json!({ "id": null, "url": USUAL }));
    let off = json!({ "id": null, "url": "", "off": true });
    assert_eq!(now["then"], off);

    let window = restaurant.post(&format!("{WINDOW}/slots"), &night).await;
    assert_eq!(
        (window.status, window.json()["error"].clone()),
        (422, json!("power_unavailable"))
    );
    let window = restaurant.read("display=window").await["displays"][0].take();
    assert_eq!(window["switches_off"], false);

    // The rest of the schedule is copied without the nights.
    let lunch = &restaurant.lunch;
    let single = format!("page={lunch}&weekdays=&first={MONDAY}&start=11:30&end=14:30");
    restaurant.accepted(&slots, &single).await;
    let fields = format!("first={MONDAY}&displays=window");
    restaurant.accepted(&format!("{HALL}/copy"), &fields).await;
    let window = restaurant.read("display=window").await["displays"][0].take();
    let copied = window["slots"].as_array().unwrap();
    assert_eq!(copied.len(), 1);
    assert_eq!(copied[0]["page"], *lunch);
}

#[tokio::test]
async fn a_copy_is_refused_where_its_pages_cannot_be_shown() {
    let restaurant = Restaurant::new().await;
    let workspace = restaurant.bench.app.accounts.origin_workspace().unwrap();
    let local = "http://192.0.2.5/";
    let schedules = &restaurant.bench.app.schedules;
    let page = schedules.add_page(&workspace, "Local", local).unwrap().id;
    restaurant
        .accepted(
            &format!("{HALL}/slots"),
            &format!("page={page}&weekdays=1&first={MONDAY}&start=11:30&end=14:30"),
        )
        .await;
    let copy = format!("{HALL}/copy");
    let shown = restaurant
        .bench
        .get(
            &format!("{copy}?from={MONDAY}"),
            &[restaurant.bench.session()],
        )
        .await
        .json();
    assert_eq!(shown["displays"][0]["showable"], false);
    for (fields, status, error) in [
        (
            format!("first={MONDAY}&displays=window"),
            422,
            "https_url_required",
        ),
        (
            format!("first={MONDAY}&displays=nowhere"),
            404,
            "unknown_display",
        ),
        (
            "first=demain&displays=window".to_owned(),
            422,
            "invalid_days",
        ),
        (
            "first=9999-12-31&displays=window".to_owned(),
            422,
            "too_far_days",
        ),
    ] {
        let refused = restaurant.post(&copy, &fields).await;
        assert_eq!(refused.json()["error"], error, "{fields}");
        assert_eq!(refused.status, status, "{fields}");
    }
    let window = restaurant.read("display=window").await;
    assert_eq!(window["displays"][0]["slots"], json!([]));
}

#[tokio::test]
async fn a_page_someone_chose_is_shown_with_its_end_until_the_schedule_resumes() {
    let restaurant = Restaurant::new().await;
    let later = format!("page=&weekdays=1&first={MONDAY}&start=11:30&end=14:30");
    restaurant
        .accepted(&format!("{WINDOW}/slots"), &later)
        .await;
    let order = format!("value={OTHER}");
    restaurant.accepted("/displays/window/url", &order).await;
    assert_eq!(
        restaurant.window().await,
        json!({
            "page": { "id": null, "url": OTHER },
            "off": false,
            "source": "manual",
            "slot": null,
            "until": "2045-01-02T11:30",
            "then": { "id": null, "url": USUAL },
        })
    );
    let message = restaurant.accepted(&format!("{WINDOW}/resume"), "").await;
    assert_eq!(message, "« Vitrine » suit de nouveau son programme.");
    assert_eq!(restaurant.window().await["source"], "usual");
}

#[tokio::test]
async fn the_usual_page_and_the_time_zone_are_chosen() {
    let restaurant = Restaurant::new().await;
    let lunch = &restaurant.lunch;
    let usual = format!("{HALL}/usual-page");
    restaurant.accepted(&usual, &format!("page={lunch}")).await;
    let hall = restaurant.hall("").await;
    assert_eq!(hall["usual"], json!({ "id": lunch, "url": LUNCH }));
    restaurant.accepted(&usual, &format!("url={OTHER}")).await;
    let hall = restaurant.hall("").await;
    assert_eq!(hall["usual"], json!({ "id": null, "url": OTHER }));

    let zone = format!("{SCHEDULE}/time-zone");
    restaurant.accepted(&zone, "time_zone=Europe/Paris").await;
    assert_eq!(restaurant.read("").await["time_zone"], "Europe/Paris");
    let refused = restaurant.post(&zone, "time_zone=Europe/Nowhere").await;
    assert_eq!(refused.json()["error"], "unknown_time_zone");
}

#[tokio::test]
async fn a_shared_resource_never_shows_its_secret_address() {
    let restaurant = Restaurant::new().await;
    restaurant
        .bench
        .database()
        .execute(
            "UPDATE displays SET url='https://suivi.relay.example.test/_relay/enter#secret'",
            [],
        )
        .unwrap();
    let hall = restaurant.hall("").await;
    assert_eq!(
        hall["usual"],
        json!({ "id": null, "url": "Ressource relayée" })
    );
}

#[tokio::test]
async fn a_refused_change_says_why_and_changes_nothing() {
    let restaurant = Restaurant::new().await;
    let lunch = &restaurant.lunch;
    let hours = "start=11:30&end=14:30";
    let workspace = restaurant.bench.app.accounts.origin_workspace().unwrap();
    let schedules = &restaurant.bench.app.schedules;
    let http = schedules
        .add_page(&workspace, "Local", "http://192.0.2.5/")
        .unwrap()
        .id;
    for (path, fields, status, error) in [
        (
            format!("{HALL}/slots"),
            format!("weekdays=8&first={MONDAY}&{hours}"),
            422,
            "invalid_days",
        ),
        (
            format!("{HALL}/slots"),
            format!("weekdays=1&first=demain&{hours}"),
            422,
            "invalid_days",
        ),
        // No Sunday between these two days.
        (
            format!("{HALL}/slots"),
            format!("weekdays=7&first={MONDAY}&last=2045-01-04&{hours}"),
            422,
            "invalid_days",
        ),
        (
            format!("{HALL}/slots"),
            format!("weekdays=&first=2020-01-01&{hours}"),
            422,
            "past_days",
        ),
        (
            format!("{HALL}/slots"),
            format!("weekdays=&first=2100-01-01&{hours}"),
            422,
            "too_far_days",
        ),
        (
            format!("{HALL}/slots"),
            format!("weekdays=1&first={MONDAY}&last=9999-12-31&{hours}"),
            422,
            "too_far_days",
        ),
        (
            format!("{HALL}/slots"),
            format!("weekdays=1&first={MONDAY}&start=25:00&end=14:30"),
            422,
            "invalid_hours",
        ),
        (
            format!("{HALL}/slots"),
            format!("page=missing&weekdays=1&first={MONDAY}&{hours}"),
            404,
            "unknown_page",
        ),
        (
            "/app/api/displays/nowhere/slots".to_owned(),
            format!("page={lunch}&weekdays=1&first={MONDAY}&{hours}"),
            404,
            "unknown_display",
        ),
        (
            format!("{WINDOW}/slots"),
            format!("page={http}&weekdays=1&first={MONDAY}&{hours}"),
            422,
            "https_url_required",
        ),
        (
            format!("{WINDOW}/usual-page"),
            format!("page={http}"),
            422,
            "https_url_required",
        ),
        (
            format!("{HALL}/usual-page"),
            "url=ftp://a.test/".to_owned(),
            422,
            "invalid_url",
        ),
        (
            format!("{HALL}/refreshes"),
            format!("weekdays=1&first={MONDAY}&time="),
            422,
            "invalid_hours",
        ),
    ] {
        let refused = restaurant.post(&path, &fields).await;
        assert_eq!(refused.json()["error"], error, "{fields}");
        assert_eq!(refused.status, status, "{fields}");
    }
    let body = restaurant.read("").await;
    for display in body["displays"].as_array().unwrap() {
        assert_eq!(display["slots"], json!([]));
        assert_eq!(display["refreshes"], json!([]));
    }
    let forged = restaurant
        .bench
        .post(
            &format!("{HALL}/resume"),
            "csrf=x",
            &[restaurant.bench.session()],
        )
        .await;
    assert_eq!(forged.status, 403);
    assert_eq!(
        restaurant.post(&format!("{HALL}/other"), "").await.status,
        404
    );
}

#[tokio::test]
async fn a_page_a_browser_shows_keeps_an_address_browsers_accept() {
    let restaurant = Restaurant::new().await;
    let lunch = &restaurant.lunch;
    let page = format!("/app/api/pages/{lunch}");
    let local = "name=Menu&url=http://192.0.2.5/&color=sage";
    let slot = format!("page={lunch}&weekdays=1&first={MONDAY}&start=11:30&end=14:30");
    restaurant.accepted(&format!("{HALL}/slots"), &slot).await;
    restaurant.accepted(&page, local).await;

    let https = format!("name=Menu&url={LUNCH}&color=sage");
    restaurant.accepted(&page, &https).await;
    restaurant.accepted(&format!("{WINDOW}/slots"), &slot).await;
    let refused = restaurant.post(&page, local).await;
    assert_eq!(refused.status, 422);
    assert_eq!(refused.json()["error"], "https_url_required");
    assert_eq!(refused.json()["place"], format!("page:{lunch}"));
    restaurant.accepted(&page, &https).await;
}

#[tokio::test]
async fn an_api_token_neither_reads_nor_changes_the_schedule() {
    let bench = Bench::with(true, with_account);
    let token =
        crate::storage::api_tokens::create(&bench.database(), "owner", "Tableau", None, 1).unwrap();
    let authorization = format!("Bearer {token}");
    let headers = [(header::AUTHORIZATION, authorization.as_str())];
    let read = bench.get(SCHEDULE, &headers).await;
    assert_eq!(read.json()["error"], "api_token_not_accepted");
    let resumed = bench.post(&format!("{HALL}/resume"), "", &headers).await;
    assert_eq!(resumed.json()["error"], "api_token_not_accepted");
}
