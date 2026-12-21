fn main() -> Result<(), serde_json::Error> {
    let doc = troupe_contract::openrpc::document();
    println!("{}", serde_json::to_string_pretty(&doc)?);
    Ok(())
}
