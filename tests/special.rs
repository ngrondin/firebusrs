use firebus::{core::{Firebus, payload::Payload}, data::datamap::DataMap};


#[test]
fn call_db() {
    let firebus = Firebus::with_network("firebustest", "firebuspassword0");
    let mut reqmap = DataMap::new();
    reqmap.put_string("object", "configs");
    reqmap.put_map("filter", DataMap::new());
    let req: Payload = Payload::from_datamap(reqmap);
    let res = firebus.request_service("db", &req);
    match res {
        Ok(resp) => {
            let respmap = resp.get_datamap().unwrap();
            println!("{}", respmap);
        },
        Err(err) => {
            println!("Error: {}", err);
        }
    }
}
