use std::fs::File;
use std::io::{self, BufRead, BufReader, Read, Seek, Write};

const CHANNEL_INDICATOR: &str = "Image Data: S [";

#[derive(Debug)]
enum TraceType {
    Trace,
    Retrace,
}
// a struct with optional fields for the metadata that can be incrementally populated
#[derive(Debug)]
struct ChannelMetadata {
    name: String,
    description: String,
    data_start_byte: usize,
    length_bytes: usize,
    bytes_per_pixel: usize,
    pixels_x: u32,
    pixels_y: u32,
    trace_type: TraceType,
    metres_x: f32,
    metres_y: f32,
    pixels_to_metres_x: f32,
    pixels_to_metres_y: f32,
}

// #[derive(Default)] sets all fields to their default values, which is None for Option<T>
#[derive(Default)]
struct ChannelMetadataPartial {
    name: Option<String>,
    description: Option<String>,
    data_start_byte: Option<usize>,
    length_bytes: Option<usize>,
    bytes_per_pixel: Option<usize>,
    pixels_x: Option<u32>,
    pixels_y: Option<u32>,
    trace_type: Option<TraceType>,
    metres_x: Option<f32>,
    metres_y: Option<f32>,
    // pixels_to_metres_x - computed so not needed.
    // pixels_to_metres_y - computed so not needed.
}

struct ChannelMetadataLinePattern {
    // &'static str means the string is a literal that lives for the entire program's life and can be used
    // as a constant, this is needed to be able to make this registry a constant
    before_string: &'static str,
    after_string: &'static str,
    parser_function:
        fn(&mut ChannelMetadataPartial, &str) -> Result<(), Box<dyn std::error::Error>>,
}

const CHANNEL_METADATA_LINE_PATTERNS: &[ChannelMetadataLinePattern] = &[
    //  note that rust figures out what the type should be and coerces it in value.parse() here!
    ChannelMetadataLinePattern {
        before_string: r"\Data offset: ",
        after_string: r"",
        parser_function: |channel_partial_metadata, value| {
            channel_partial_metadata.data_start_byte = Some(value.parse()?);
            return Ok(());
        },
    },
    ChannelMetadataLinePattern {
        before_string: r"\Data length: ",
        after_string: r"",
        parser_function: |channel_partial_metadata, value| {
            channel_partial_metadata.length_bytes = Some(value.parse()?);
            return Ok(());
        },
    },
    ChannelMetadataLinePattern {
        before_string: r"\Bytes/pixel: ",
        after_string: r"",
        parser_function: |channel_partial_metadata, value| {
            channel_partial_metadata.bytes_per_pixel = Some(value.parse()?);
            return Ok(());
        },
    },
    ChannelMetadataLinePattern {
        before_string: r"\Samps/line: ",
        after_string: r"",
        parser_function: |channel_partial_metadata, value| {
            channel_partial_metadata.pixels_x = Some(value.parse()?);
            return Ok(());
        },
    },
    ChannelMetadataLinePattern {
        before_string: r"\Number of lines: ",
        after_string: r"",
        parser_function: |channel_partial_metadata, value| {
            channel_partial_metadata.pixels_y = Some(value.parse()?);
            return Ok(());
        },
    },
    ChannelMetadataLinePattern {
        before_string: r"\Line Direction: ",
        after_string: r"",
        parser_function: |channel_partial_metadata, value| {
            channel_partial_metadata.trace_type = match value {
                "Trace" => Some(TraceType::Trace),
                "Retrace" => Some(TraceType::Retrace),
                _ => return Err(format!("invalid trace type: {value}").into()),
            };
            return Ok(());
        },
    },
    ChannelMetadataLinePattern {
        before_string: r"Scan Size: ",
        after_string: r"",
        parser_function: |channel_partial_metadata, value| {
            // two values here split by a space and then a unit
            let value_split: Vec<&str> = value.split_whitespace().collect();
            if value_split.len() != 3 {
                return Err(format!("invalid scan size: {value}").into());
            }
            let size_x_str = value_split[0];
            let size_y_str = value_split[1];
            let units = value_split[2];
            let size_x_m: f32;
            let size_y_m: f32;
            if units == "m" {
                size_x_m = size_x_str.parse::<f32>()?;
                size_y_m = size_y_str.parse::<f32>()?;
            } else if units == "nm" {
                size_x_m = size_x_str.parse::<f32>()? * 1e-9;
                size_y_m = size_y_str.parse::<f32>()? * 1e-9;
            } else {
                return Err(format!("invalid units in scan size: {units}").into());
            }
            channel_partial_metadata.metres_x = Some(size_x_m);
            channel_partial_metadata.metres_y = Some(size_y_m);
            return Ok(());
        },
    },
];

impl ChannelMetadataPartial {
    fn check_and_make_full(self) -> Result<ChannelMetadata, String> {
        let pixels_x = self.pixels_x.ok_or("missing pixels_x")?;
        let pixels_y = self.pixels_y.ok_or("missing pixels_y")?;
        let metres_x = self.metres_x.ok_or("missing metres_x")?;
        let metres_y = self.metres_y.ok_or("missing metres_y")?;
        Ok(ChannelMetadata {
            // for each field, check if it is Some with `ok_or`, and if it is None, return an error with a message
            name: self.name.ok_or("missing name")?,
            description: self.description.ok_or("missing description")?,
            data_start_byte: self.data_start_byte.ok_or("missing data_start_byte")?,
            length_bytes: self.length_bytes.ok_or("missing length_bytes")?,
            bytes_per_pixel: self.bytes_per_pixel.ok_or("missing bytes_per_pixel")?,
            pixels_x: self.pixels_x.ok_or("missing pixels_x")?,
            pixels_y: self.pixels_y.ok_or("missing pixels_y")?,
            trace_type: self.trace_type.ok_or("missing trace_type")?,
            metres_x: self.metres_x.ok_or("missing metres_x")?,
            metres_y: self.metres_y.ok_or("missing metres_y")?,
            pixels_to_metres_x: metres_x / pixels_x as f32,
            pixels_to_metres_y: metres_y / pixels_y as f32,
        })
    }
}

// needs a lifetime for the returned string slice, since rust doesn't know if it should
// be valid for the lifetime of the line, or before/after string
fn extract_between<'a>(line: &'a str, before: &str, after: &str) -> Option<&'a str> {
    let before_start_index = line.find(before)?;
    let value_start_index = before_start_index + before.len();
    let rest_of_string = &line[value_start_index..];
    if after.is_empty() {
        return Some(rest_of_string.trim());
    } else {
        let after_start_index = rest_of_string.find(after)?;
        return Some(rest_of_string[..after_start_index].trim());
    }
}

fn try_decoding_with_offset(data: &[u8], offset: usize) {
    println!("\n looking at offset: {offset} (0x{offset:x} ---")
}

// the value passed into the function is a borrowed immutable reference to a [u8; 2]
// when the value is passed in, it is matched to &two_bytes
// matching to &two_bytes means that two_bytes has type [u8; 2]
// so the value the pointer &[u8; 2] is pointing to is copied into a new variable, two_bytes
// this would also work with a mutable reference which would mean mutating the local copy
// would not mutate the original value.
fn try_decoding_two_bytes(&two_bytes: &[u8; 2]) -> Result<(), Box<dyn std::error::Error>> {
    if two_bytes.len() < 2 {
        println!("not enough bytes to decode two bytes");
        return Err("not enough bytes to decode two bytes".into());
    }

    println!(
        "u16 LE: {:<12} | BE: {}",
        u16::from_le_bytes(two_bytes),
        u16::from_be_bytes(two_bytes)
    );
    println!(
        "i16 LE: {:<12} | BE: {}",
        i16::from_le_bytes(two_bytes),
        i16::from_be_bytes(two_bytes)
    );

    return Ok(());
}

// note that &mut file: &mut File would mean that the &mut File would be
// dereferenced so that file is of type File rather than &mut File,
// which would require File to be copied into a new variable
// but File does not implement Copy.
fn try_decoding_four_bytes_from_file(file: &mut File) -> io::Result<()> {
    let mut four_bytes = [0u8; 4];
    let num_bytes_read = file.read(&mut four_bytes)?;
    println!("read {num_bytes_read} bytes");

    println!(
        "u32 LE: {:<12} | BE: {}",
        u32::from_le_bytes(four_bytes),
        u32::from_be_bytes(four_bytes)
    );
    println!(
        "i32 LE: {:<12} | BE: {}",
        i32::from_le_bytes(four_bytes),
        i32::from_be_bytes(four_bytes)
    );
    println!(
        "f32 LE: {:<12.4e} | BE: {:.4e}",
        f32::from_le_bytes(four_bytes),
        f32::from_be_bytes(four_bytes)
    );
    return Ok(());
}

fn try_decoding_four_bytes(&four_bytes: &[u8; 4]) -> Result<(), Box<dyn std::error::Error>> {
    if four_bytes.len() < 4 {
        println!("not enough bytes to decode four bytes");
        return Err("not enough bytes to decode four bytes".into());
    }

    println!(
        "u32 LE: {:<12} | BE: {}",
        u32::from_le_bytes(four_bytes),
        u32::from_be_bytes(four_bytes)
    );
    println!(
        "i32 LE: {:<12} | BE: {}",
        i32::from_le_bytes(four_bytes),
        i32::from_be_bytes(four_bytes)
    );
    println!(
        "f32 LE: {:<12.4e} | BE: {:.4e}",
        f32::from_le_bytes(four_bytes),
        f32::from_be_bytes(four_bytes)
    );

    return Ok(());
}

fn try_decoding_eight_bytes(&eight_bytes: &[u8; 8]) -> Result<(), Box<dyn std::error::Error>> {
    if eight_bytes.len() < 8 {
        println!("not enough bytes to decode four bytes");
        return Err("not enough bytes to decode four bytes".into());
    }

    println!(
        "f64 LE: {:<12.4e} | BE: {:.4e}",
        f64::from_le_bytes(eight_bytes),
        f64::from_be_bytes(eight_bytes)
    );

    return Ok(());
}

fn try_read_string(file: &mut File, num_bytes: usize) -> String {
    let mut bytes = vec![0u8; num_bytes];
    let _bytes_read = file.read(&mut bytes);
    let string = String::from_utf8(bytes);
    match string {
        Ok(string) => {
            println!("string: [{string}]");
            return string;
        }
        Err(error) => {
            println!("error!");
            println!("{error}");
            return String::from("INVALID");
        }
    }
}

fn find_header_length(file: &mut File) -> Result<i32, Box<dyn std::error::Error>> {
    let mut reader = BufReader::new(file);
    let mut line = String::new();
    loop {
        line.clear();
        let bytes_read = reader.read_line(&mut line)?; // read until newline and populate `line`
        if bytes_read == 0 {
            // this is an invalid file, raise an error
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "Invalid .spm file, no header length in metadata under `Data length: <int>`",
            )
            .into()); // note that .into is needed to convert io::Error into Box<dyn std::error::Error>
        }
        if line.contains("Data length: ") {
            let line_split = line.split("Data length: ").collect::<Vec<&str>>();
            let data_length_str: &str = line_split[1].trim();
            let header_length_int: i32 = data_length_str.parse()?;
            return Ok(header_length_int);
        }
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut file = File::open("./data/minicircle.spm")?;
    let total_size = file.metadata()?.len();
    let file_metadata = file.metadata()?;
    println!("file size in mb: {}", total_size as f64 / 1024.0 / 1024.0);

    let header_length_int = find_header_length(&mut file)?;
    println!("header length in bytes: {header_length_int}");

    // read the header and convert to a vec of lines
    // usize is needed here since collections need lengths that make sense
    // negatives are not allowed
    // and system architecture changes this too, 32 bit has a max that is different to 64
    file.seek(io::SeekFrom::Start(0))?;
    let mut header_bytes = vec![0u8; header_length_int as usize];
    let _ = file.read(&mut header_bytes)?;
    let header_lines_bytes: Vec<&[u8]> = header_bytes.split(|&byte| byte == b'\n').collect();
    // now the header is not utf8, it's actually latin1
    // utf8 uses the leading bits of a byte as a signal, so 0-127 are valid, but
    // 128-255 are not valid utf8, but they are valid latin1 - the first bit is just
    // a signal to tell if that utf8 is a single byte or a multi-byte character
    let header_lines_string: Vec<String> = header_lines_bytes
        .iter()
        .map(|line_bytes| {
            line_bytes
                .iter()
                .map(|&byte| byte as char)
                .collect::<String>()
        })
        .collect();

    for (line_index, line) in header_lines_string.iter().enumerate() {
        println!("line {line_index}: {line}");
    }

    // find the channels
    let mut channel_metadatas: Vec<ChannelMetadata> = Vec::new();
    for (line_index, line_string) in header_lines_string.iter().enumerate() {
        if line_string.contains(CHANNEL_INDICATOR) {
            let channel_name: String;
            let channel_description: String;
            // get the channel name and description from the line
            println!("found channel indicator in line {line_index}: {line_string}");
            let line_split = line_string.split_once(CHANNEL_INDICATOR);
            match line_split {
                Some((_prefix, value)) => {
                    let channel_split = value.split_once("] ");
                    match channel_split {
                        Some((channel_name_match, channel_description_match)) => {
                            let description = channel_description_match.replace("\"", "");
                            channel_name = channel_name_match.to_string();
                            channel_description = description;
                        }
                        None => {
                            println!("no channel split found");
                            continue;
                        }
                    }
                }
                None => {
                    println!("no split found");
                    continue;
                }
            }

            // create a new ChannelMetadataPartial struct to hold the metadata for this channel until
            // all data is found
            let mut channel_metadata_partial = ChannelMetadataPartial::default();
            // expects an Option<String> so into() can be used to convert it.
            channel_metadata_partial.name = channel_name.clone().into();
            channel_metadata_partial.description = channel_description.clone().into();

            // loop over lines now until metadata is found or a new channel is found or the end of the header is reached
            let mut header_line_index = line_index + 1;
            loop {
                // check for end of header
                if header_line_index >= header_lines_string.len() {
                    // log a warning that this channel's metadata is incomplete
                    println!(
                        "warning: reached end of header while looking for metadata for channel {channel_name}"
                    );
                    break;
                }

                let header_line = &header_lines_string[header_line_index];

                // Check for new channel indicator
                if extract_between(header_line, CHANNEL_INDICATOR, "] ").is_some() {
                    println!(
                        "found new channel indicator in line {header_line_index}: {header_line}"
                    );
                    break;
                }

                // check for metadata patterns
                for pattern in CHANNEL_METADATA_LINE_PATTERNS {
                    if let Some(value) =
                        extract_between(header_line, pattern.before_string, pattern.after_string)
                    {
                        // call the parser function for this pattern
                        // note that structs can have functions named the same as fields
                        // so we need to tell rust to use the function and not the field by
                        // using 'fully qualified syntax'
                        // here we want rust to grab the field first and then
                        // call the function stored inside it
                        // so we wrap the field in perentheses
                        (pattern.parser_function)(&mut channel_metadata_partial, value)?; // remmeber that it can fail
                        break;
                    }
                }

                header_line_index += 1;
            }

            // check if all the metadata was found
            let channel_metadata_result = channel_metadata_partial.check_and_make_full();
            match channel_metadata_result {
                Ok(channel_metadata) => {
                    println!("found channel metadata for {channel_name}: {channel_metadata:#?}");
                    channel_metadatas.push(channel_metadata);
                }
                Err(error) => {
                    println!("warning: incomplete metadata for channel {channel_name}: {error}");
                }
            }
        }
    }

    let channel_to_get = "ZSensor";

    let channel_metadata = channel_metadatas
        .iter()
        .find(|metadata| metadata.name == channel_to_get)
        .ok_or(format!("channel {channel_to_get} not found"))?;

    // get the data
    let data_start_byte: u64 = u64::try_from(channel_metadata.data_start_byte)?;
    let data_length_bytes: u64 = u64::try_from(channel_metadata.length_bytes)?;
    let num_pixels: u64 = u64::try_from(channel_metadata.pixels_x * channel_metadata.pixels_y)?;
    let bytes_per_pixel: u64 = u64::try_from(channel_metadata.bytes_per_pixel)?;
    println!(
        "channel {channel_to_get} data starts at byte {data_start_byte}, length {data_length_bytes} bytes, {num_pixels} pixels, {bytes_per_pixel} bytes per pixel"
    );
    // let calculated_bytes_per_pixel = data_length_bytes / num_pixels;
    // println!(
    //     "calculated bytes per pixel: {calculated_bytes_per_pixel}, expected: {bytes_per_pixel}"
    // );

    let mut reader: BufReader<&mut File> = BufReader::new(&mut file);
    reader.seek(io::SeekFrom::Start(80960))?;
    let mut data_buffer = vec![0u8; data_length_bytes as usize];
    // read the data into the buffer
    let bytes_read = reader.read(&mut data_buffer[..])?;
    // try_decoding_two_bytes(&data_buffer[0..2].try_into().unwrap())?;
    // println!();
    // try_decoding_two_bytes(&data_buffer[2..4].try_into().unwrap())?;
    // println!();
    // // try_decoding_two_bytes(&data_buffer[4..6].try_into().unwrap())?;
    // try_decoding_four_bytes(&data_buffer[4..8].try_into().unwrap())?;
    // println!();
    // try_decoding_two_bytes(&data_buffer[6..8].try_into().unwrap())?;
    // try_decoding_four_bytes(&data_buffer[2..6].try_into().unwrap())?;

    let rows = channel_metadata.pixels_y as usize;
    let cols = channel_metadata.pixels_x as usize;
    let mut image: Vec<Vec<f32>> = vec![vec![0.0; cols]; rows];

    for row in 0..rows {
        for col in 0..cols {
            let pixel_index = row * cols + col;
            let pixel_start_byte = pixel_index * 4;
            let pixel_end_byte = pixel_start_byte + 4;
            let pixel_bytes: [u8; 4] = data_buffer[pixel_start_byte..pixel_end_byte].try_into()?;
            image[row][col] = f32::from_le_bytes(pixel_bytes);
        }
    }

    let image_min: f32 = image.iter().flatten().min()?;

    return Ok(());
}

// notes ==========
// the first channel, zsensor is stated as starting very deep into the file
// before that, is some data outlined in the header, starting at 80960 which is expected
// but lasting for 4194304 bytes
// 4194304 / (1024*1024) = 4 bytes per pixel, if this is an image
// it's apparently a retrace, but there is no channel name? could it be height?
//
