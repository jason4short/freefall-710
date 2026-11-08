//! The page the user drives the simulation from, served on its own thread.
//! It only exchanges plain data with the simulation thread, through
//! [`Page`].

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};
use tiny_http::{Header, Method, Request, Response, Server};

use crate::panel::WidgetData;

/// Something the user did on the page, for the simulation thread to apply.
pub enum Input {
    /// To widget `id` of the front panel.
    Widget { id: String, input: Value },
    /// Simulated seconds per real second.
    Speed(f64),
    /// To the WiFi surroundings (see [`crate::wifi::Wifi::input`]).
    Wifi(Value),
}

/// The page's side of the simulator: what the page shows, written by the
/// simulation thread, and the inputs from it, applied by the simulation
/// thread. The page's server only reads and queues.
#[derive(Default)]
pub struct Page {
    /// Inputs from the page, waiting to be applied.
    pub inputs: VecDeque<Input>,
    /// The front panel, as [`crate::panel::Panel::describe`] gives it.
    pub panel: Value,
    /// The latest view of the board, the WiFi and the simulation, for the
    /// page to show.
    pub view: Value,
    /// Firmware log lines with their numbers, most recent last.
    pub log: VecDeque<(usize, String)>,
    /// The latest bulk data of each widget that has any, by id.
    pub data: HashMap<String, WidgetData>,
}

/// Log lines kept for the page.
pub const LOG_LINES_KEPT: usize = 2000;

/// The page and its scripts.
const ASSETS: &[(&str, &str, &str)] = &[
    (
        "/",
        "text/html; charset=utf-8",
        include_str!("../web/index.html"),
    ),
    ("/style.css", "text/css", include_str!("../web/style.css")),
    ("/app.js", "text/javascript", include_str!("../web/app.js")),
    (
        "/widgets/segment_lcd.js",
        "text/javascript",
        include_str!("../web/widgets/segment_lcd.js"),
    ),
    (
        "/widgets/tft.js",
        "text/javascript",
        include_str!("../web/widgets/tft.js"),
    ),
    (
        "/widgets/buttons.js",
        "text/javascript",
        include_str!("../web/widgets/buttons.js"),
    ),
    (
        "/widgets/knob.js",
        "text/javascript",
        include_str!("../web/widgets/knob.js"),
    ),
    (
        "/widgets/switches.js",
        "text/javascript",
        include_str!("../web/widgets/switches.js"),
    ),
    (
        "/widgets/temperatures.js",
        "text/javascript",
        include_str!("../web/widgets/temperatures.js"),
    ),
    (
        "/widgets/outputs.js",
        "text/javascript",
        include_str!("../web/widgets/outputs.js"),
    ),
];

/// Answers the page's requests until the process ends.
pub fn serve(server: Server, page: Arc<Mutex<Page>>) {
    for request in server.incoming_requests() {
        let _ = handle(request, &page);
    }
}

fn handle(mut request: Request, page: &Mutex<Page>) -> std::io::Result<()> {
    let url = request.url().to_string();
    let (path, query) = url.split_once('?').unwrap_or((&url, ""));
    let response = match (request.method(), path) {
        (Method::Get, "/panel") => json_response(&page.lock().unwrap().panel),
        (Method::Get, "/view") => {
            let log_after: Option<usize> = query
                .strip_prefix("log_after=")
                .and_then(|n| n.parse().ok());
            let page = page.lock().unwrap();
            let log: Vec<Value> = page
                .log
                .iter()
                .filter(|(n, _)| log_after.is_none_or(|after| *n > after))
                .map(|(n, line)| json!([n, line]))
                .collect();
            let mut view = page.view.clone();
            view["log"] = Value::Array(log);
            json_response(&view)
        }
        (Method::Get, path) if path.starts_with("/data/") => {
            let data = page
                .lock()
                .unwrap()
                .data
                .get(&path["/data/".len()..])
                .cloned();
            match data {
                Some(data) => Response::from_data(data.bytes.as_slice())
                    .with_header(header("Content-Type", data.content_type)),
                None => Response::from_string("not found").with_status_code(404),
            }
        }
        (Method::Post, "/input") => {
            let mut body = String::new();
            request.as_reader().read_to_string(&mut body)?;
            match serde_json::from_str::<Value>(&body)
                .ok()
                .and_then(parse_input)
            {
                Some(input) => {
                    page.lock().unwrap().inputs.push_back(input);
                    Response::from_string("").with_status_code(204)
                }
                None => Response::from_string("unrecognised input").with_status_code(400),
            }
        }
        (Method::Get, path) => match ASSETS.iter().find(|(asset, ..)| *asset == path) {
            Some((_, content_type, body)) => {
                Response::from_string(*body).with_header(header("Content-Type", content_type))
            }
            None => Response::from_string("not found").with_status_code(404),
        },
        _ => Response::from_string("not found").with_status_code(404),
    };
    request.respond(response.with_header(header("Cache-Control", "no-store")))
}

fn parse_input(input: Value) -> Option<Input> {
    Some(match input["target"].as_str()? {
        "widget" => {
            Input::Widget { id: input["id"].as_str()?.into(), input: input["input"].clone() }
        }
        "speed" => Input::Speed(
            input["speed"]
                .as_f64()
                .filter(|s| *s > 0.0 && *s <= 3600.0)?,
        ),
        "wifi" => Input::Wifi(input["input"].clone()),
        _ => return None,
    })
}

fn json_response(value: &Value) -> Response<std::io::Cursor<Vec<u8>>> {
    Response::from_string(value.to_string()).with_header(header("Content-Type", "application/json"))
}

fn header(name: &str, value: &str) -> Header {
    Header::from_bytes(name, value).expect("valid header")
}
