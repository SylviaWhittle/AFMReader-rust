use image::GrayImage;
use std::fs::File;
use std::io::{self, BufRead, BufReader, Read, Seek};

const CHANNEL_INDICATOR: &str = "Image Data: S [";

/// Enum to represent the type of trace in the image data.
///
/// Trace is the forward pass of the scanning process,
/// while Retrace is the backward pass.
#[derive(Debug, Clone)]
enum TraceType {
    Trace,
    Retrace,
}
// a struct with optional fields for the metadata that can be incrementally populated
#[derive(Debug, Clone)]
#[allow(dead_code)]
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
#[derive(Default, Clone)]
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

/// Struct to define a pattern for parsing channel metadata lines, including a function
/// to parse the value extracted from the line - as sometimes it's not simple.
struct ChannelMetadataLinePattern {
    // &'static str means the string is a literal that lives for the entire program's life and can be used
    // as a constant, this is needed to be able to make this registry a constant
    before_string: &'static str,
    after_string: &'static str,
    parser_function:
        fn(&mut ChannelMetadataPartial, &str) -> Result<(), Box<dyn std::error::Error>>,
}

/// Constant array of metadata line patterns. This is basically a spec for
/// reading the metadata lines that are necessary for loading.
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
        before_string: r"\Scan Size: ",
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

/// Implementation for the metadata partial holder to turn it to a full metadata struct
/// ensuring that everything is present and valid.
impl ChannelMetadataPartial {
    fn check_and_make_full(&self) -> Result<ChannelMetadata, String> {
        let pixels_x = self.pixels_x.clone().ok_or("missing pixels_x")?;
        let pixels_y = self.pixels_y.clone().ok_or("missing pixels_y")?;
        let metres_x = self.metres_x.clone().ok_or("missing metres_x")?;
        let metres_y = self.metres_y.clone().ok_or("missing metres_y")?;
        Ok(ChannelMetadata {
            // for each field, check if it is Some with `ok_or`, and if it is None, return an error with a message
            name: self.name.clone().ok_or("missing name")?,
            description: self.description.clone().ok_or("missing description")?,
            data_start_byte: self
                .data_start_byte
                .clone()
                .ok_or("missing data_start_byte")?,
            length_bytes: self.length_bytes.clone().ok_or("missing length_bytes")?,
            bytes_per_pixel: self
                .bytes_per_pixel
                .clone()
                .ok_or("missing bytes_per_pixel")?,
            pixels_x: self.pixels_x.clone().ok_or("missing pixels_x")?,
            pixels_y: self.pixels_y.clone().ok_or("missing pixels_y")?,
            trace_type: self.trace_type.clone().ok_or("missing trace_type")?,
            metres_x: self.metres_x.clone().ok_or("missing metres_x")?,
            metres_y: self.metres_y.clone().ok_or("missing metres_y")?,
            pixels_to_metres_x: metres_x / pixels_x as f32,
            pixels_to_metres_y: metres_y / pixels_y as f32,
        })
    }
}

/// Extract a substring from a line, between two defined strings.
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

/// Decodes two bytes from a file and prints the results in both little-endian
/// and big-endian formats for various two-byte types.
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

/// Decodes four bytes from a file and prints the results in both little-endian
/// and big-endian formats for various four-byte types.
///
/// # Errors
/// * `io::Result<()>` - Returns `Ok(())` if successful, or an `io::Error` if reading from the file fails.
// note that &mut file: &mut File would mean that the &mut File would be
// dereferenced so that file is of type File rather than &mut File,
// which would require File to be moved into a new variable
// but File does not implement Copy.
fn try_decoding_four_bytes_from_file(file: &mut File) -> io::Result<()> {
    let mut four_bytes = [0u8; 4];
    file.read_exact(&mut four_bytes)?;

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

/// Decodes four bytes from a byte slice and prints the results in both little-endian
/// and big-endian formats for various four-byte types.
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

/// Decodes eight bytes from a byte slice and prints the results in both little-endian
/// and big-endian formats for various eight-byte types.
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

/// Reads a specified number of bytes from a file and attempts to convert them into a UTF-8 string.
fn try_read_string(
    file: &mut File,
    num_bytes: usize,
) -> Result<String, Box<dyn std::error::Error>> {
    let mut bytes = vec![0u8; num_bytes];
    file.read_exact(&mut bytes)?;
    let string = String::from_utf8(bytes);
    match string {
        Ok(string) => {
            println!("string: [{string}]");
            return Ok(string);
        }
        Err(error) => {
            println!("error!");
            println!("{error}");
            return Ok(String::from("INVALID"));
        }
    }
}

/// Finds the header length in a .spm file.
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

#[derive(Clone)]
struct ChannelData {
    channel_name: String,
    channel_metadata: ChannelMetadata,
    data: Vec<Vec<u8>>,
}

#[derive(Clone)]
struct SpmFile {
    file_path: String,
    channels: Vec<ChannelData>,
}

fn read_header(file: &mut File) -> Result<Vec<String>, Box<dyn std::error::Error>> {
    let header_length_int: i32 = find_header_length(file)?;
    // read the header and convert to a vec of lines
    // usize is needed here since collections need lengths that make sense
    // negatives are not allowed
    // and system architecture changes this too, 32 bit has a max that is different to 64
    // read the header and convert to a vec of lines
    // usize is needed here since collections need lengths that make sense
    // negatives are not allowed
    // and system architecture changes this too, 32 bit has a max that is different to 64
    file.seek(io::SeekFrom::Start(0))?;
    let mut header_bytes = vec![0u8; header_length_int as usize];
    file.read_exact(&mut header_bytes)?;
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

    for (line_index, line_string) in header_lines_string.iter().enumerate() {
        println!("line {line_index}: {line_string}");
    }

    println!("\n\n\n======================");

    return Ok(header_lines_string);
}

fn find_header_length_line(
    header_lines: &Vec<String>,
) -> Result<(usize, usize), Box<dyn std::error::Error>> {
    let mut line_index: usize = 0;
    loop {
        let line_string = match header_lines.get(line_index) {
            Some(line) => line,
            None => return Err("line index out of bounds".into()),
        };

        if line_string.contains("Data length: ") {
            let line_split = line_string.split("Data length: ").collect::<Vec<&str>>();
            let data_length_str: &str = line_split[1].trim();
            let header_length_int: usize = data_length_str.parse()?;
            return Ok((line_index, header_length_int));
        }

        line_index += 1;
    }
}

fn find_first_channel_metadata_partial(
    header_lines: &Vec<String>,
    start_line_index: usize,
) -> Result<(ChannelMetadataPartial, usize), Box<dyn std::error::Error>> {
    let mut channel_metadata_partial: ChannelMetadataPartial = ChannelMetadataPartial::default();
    let mut line_index = start_line_index;
    loop {
        let line_string = match header_lines.get(line_index) {
            Some(line) => line,
            None => break,
        };

        // check for channel indicator - if found, this is the end of the initial metadata
        if line_string.contains(CHANNEL_INDICATOR) {
            break;
        }

        // check for metadata patterns
        for pattern in CHANNEL_METADATA_LINE_PATTERNS {
            if let Some(value) =
                extract_between(line_string, pattern.before_string, pattern.after_string)
            {
                // call the parser function for this pattern and ignore errors
                (pattern.parser_function)(&mut channel_metadata_partial, value).ok();
                break;
            }
        }

        line_index += 1;
    }

    return Ok((channel_metadata_partial, line_index));
}

enum FindChannelMetadataEndReason {
    EndOfHeader,
    NewChannelFound,
}

fn find_channel_metadata(
    header_lines: &Vec<String>,
    start_line_index: usize,
) -> Result<(ChannelMetadataPartial, FindChannelMetadataEndReason, usize), Box<dyn std::error::Error>>
{
    let mut channel_metadata_partial: ChannelMetadataPartial = ChannelMetadataPartial::default();
    let mut line_index = start_line_index;

    // get name and description from the channel indicator line
    let line_string = match header_lines.get(line_index) {
        Some(line) => line,
        None => return Err("line index out of bounds".into()),
    };
    if line_string.contains(CHANNEL_INDICATOR) {
        channel_metadata_partial.name = Some(
            extract_between(line_string, CHANNEL_INDICATOR, "] ")
                .ok_or("failed to extract channel name")?
                .to_string(),
        );
        channel_metadata_partial.description = Some(
            extract_between(line_string, "] ", "")
                .ok_or("failed to extract channel description")?
                .to_string(),
        );
    } else {
        return Err("line does not contain channel indicator".into());
    }

    // find the channel's metadata
    loop {
        line_index += 1;
        let line_string = match header_lines.get(line_index) {
            Some(line) => line,
            None => return Err("line index out of bounds".into()),
        };

        // check for channel indicator - if found, this is the end of the initial metadata
        if line_string.contains(CHANNEL_INDICATOR) {
            return Ok((
                channel_metadata_partial,
                FindChannelMetadataEndReason::NewChannelFound,
                line_index,
            ));
        }

        // check for metadata patterns
        for pattern in CHANNEL_METADATA_LINE_PATTERNS {
            if let Some(value) =
                extract_between(line_string, pattern.before_string, pattern.after_string)
            {
                // call the parser function for this pattern but ignore errors
                (pattern.parser_function)(&mut channel_metadata_partial, value).ok();
                break;
            }
        }

        // check if reached the end of the header
        if line_index == header_lines.len() - 1 {
            return Ok((
                channel_metadata_partial,
                FindChannelMetadataEndReason::EndOfHeader,
                line_index,
            ));
        }
    }
}

fn find_channels(
    header_lines: Vec<String>,
) -> Result<Vec<ChannelMetadata>, Box<dyn std::error::Error>> {
    // find the channels
    let mut channel_metadatas: Vec<ChannelMetadata> = Vec::new();
    let mut first_channel_metadata_partial = ChannelMetadataPartial::default();
    let mut channel_metadata_partial: ChannelMetadataPartial = ChannelMetadataPartial::default();

    // find the start of the real metadata (past the header's metadata)
    let (header_size_line_index, _header_size) = find_header_length_line(&header_lines)?;

    let (first_channel_metadata_partial, mut current_line_index) =
        find_first_channel_metadata_partial(&header_lines, header_size_line_index + 1)?;

    // now at the first proper channel listing, start reading channels
    loop {
        let (channel_metadata_partial, find_channel_metadata_end_reason, next_line_index) =
            find_channel_metadata(&header_lines, current_line_index)?;
        current_line_index = next_line_index;

        match find_channel_metadata_end_reason {
            FindChannelMetadataEndReason::NewChannelFound => {
                // check if all the metadata was found
                let channel_metadata_result = channel_metadata_partial.check_and_make_full();
                match channel_metadata_result {
                    Ok(channel_metadata) => {
                        println!(
                            "found channel metadata for {}: {channel_metadata:#?}",
                            channel_metadata.name
                        );
                        channel_metadatas.push(channel_metadata);
                    }
                    Err(error) => {
                        println!(
                            "warning: incomplete metadata for channel {}: {error}",
                            channel_metadata_partial
                                .name
                                .unwrap_or("unknown".to_string())
                        );
                    }
                }
            }
            FindChannelMetadataEndReason::EndOfHeader => {
                // check if all the metadata was found
                let channel_metadata_result = channel_metadata_partial.check_and_make_full();
                match channel_metadata_result {
                    Ok(channel_metadata) => {
                        println!(
                            "found channel metadata for {}: {channel_metadata:#?} - end of header - this is unexpected as it is usual to have trailing channels to apply to the data loose in the early lines of the header.",
                            channel_metadata.name
                        );
                        channel_metadatas.push(channel_metadata);
                    }
                    Err(error) => {
                        // this is usual, try merging the partial metadata with the first channel's metadata.
                        // merge the two's metadata
                        let mut merged_channel_metadata_partial =
                            first_channel_metadata_partial.clone();

                        if merged_channel_metadata_partial.name.is_none() {
                            merged_channel_metadata_partial.name =
                                channel_metadata_partial.name.clone();
                        }
                        if merged_channel_metadata_partial.description.is_none() {
                            merged_channel_metadata_partial.description =
                                channel_metadata_partial.description.clone();
                        }
                        // try to make the merged metadata into a full metadata struct
                        let merged_channel_metadata_result =
                            merged_channel_metadata_partial.check_and_make_full();
                        match merged_channel_metadata_result {
                            Ok(merged_channel_metadata) => {
                                channel_metadatas.push(merged_channel_metadata);
                            }
                            Err(merged_error) => {
                                println!(
                                    "warning: incomplete metadata for channel {}: {error} - also failed to merge with first channel's metadata: {merged_error}",
                                    channel_metadata_partial
                                        .name
                                        .unwrap_or("unknown".to_string())
                                );
                            }
                        }
                    }
                }
                break;
            }
        }
    }

    return Ok(channel_metadatas);
}

fn save_u8_image_as_png(
    image_vector: Vec<Vec<u8>>,
    save_file_path: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    let rows = image_vector.len();
    let cols = image_vector[0].len();
    let mut image_buffer: Vec<u8> = Vec::with_capacity(rows * cols);
    for row in 0..rows {
        for col in 0..cols {
            image_buffer.push(image_vector[row][col]);
        }
    }
    let gray_image: GrayImage = GrayImage::from_raw(cols as u32, rows as u32, image_buffer)
        .ok_or("failed to create GrayImage from raw data")?;
    gray_image.save(save_file_path)?;
    return Ok(());
}

fn get_channel_image(
    file: &mut File,
    channel_metadata: &ChannelMetadata,
) -> Result<Vec<Vec<u8>>, Box<dyn std::error::Error>> {
    let data_start_byte: u64 = u64::try_from(channel_metadata.data_start_byte)?;
    let data_length_bytes: u64 = u64::try_from(channel_metadata.length_bytes)?;
    let metadata_bytes_per_pixel: u64 = u64::try_from(channel_metadata.bytes_per_pixel)?;
    let rows = channel_metadata.pixels_y as usize;
    let cols = channel_metadata.pixels_x as usize;

    let actual_bytes_per_pixel: u64 = data_length_bytes / (rows as u64 * cols as u64);
    if actual_bytes_per_pixel != metadata_bytes_per_pixel {
        println!(
            "warning: actual bytes per pixel ({actual_bytes_per_pixel}) does not match metadata bytes per pixel ({metadata_bytes_per_pixel}) - the program that made this metadata is cruel."
        );
    }

    let mut reader: BufReader<&mut File> = BufReader::new(file);
    reader.seek(io::SeekFrom::Start(data_start_byte))?;
    let mut data_buffer = vec![0u8; data_length_bytes as usize];
    // read the data into the buffer
    reader.read_exact(&mut data_buffer[..])?;
    // try_decoding_two_bytes(&data_buffer[0..2].try_into().unwrap())?;
    // println!();
    // try_decoding_two_bytes(&data_buffer[2..4].try_into().unwrap())?;
    // println!();
    // // try_decoding_two_bytes(&data_buffer[4..6].try_into().unwrap())?;
    // try_decoding_four_bytes(&data_buffer[4..8].try_into().unwrap())?;
    // println!();
    // try_decoding_two_bytes(&data_buffer[6..8].try_into().unwrap())?;
    // try_decoding_four_bytes(&data_buffer[2..6].try_into().unwrap())?;

    if actual_bytes_per_pixel != 4 {
        println!(
            "warning: actual bytes per pixel ({actual_bytes_per_pixel}) is not 4, this code only supports 4 bytes per pixel (f32) images"
        );
        return Err("unsupported bytes per pixel".into());
    }

    let mut image: Vec<Vec<f32>> = vec![vec![0.0; cols]; rows];

    for row in 0..rows {
        for col in 0..cols {
            let pixel_index = row * cols + col;
            let pixel_start_byte = pixel_index * actual_bytes_per_pixel as usize;
            let pixel_end_byte = pixel_start_byte + actual_bytes_per_pixel as usize;
            let pixel_bytes: [u8; 4] = data_buffer[pixel_start_byte..pixel_end_byte].try_into()?;
            image[row][col] = f32::from_le_bytes(pixel_bytes);
        }
    }

    // f32 doesn't implement Ord, so can't compare sizes, since f32 can be NaN
    // so the way around this is to use .reduce() which allows
    // putting a comparision function in, in this case, f32::min which
    // takes two f32s and returns the smaller one, in the case of NaN, it
    // returns the non-NaN value.
    // .copied() is needed to copy the values out of the iterator since iter()
    // returns references to the values, and reduce() needs the values themselves?
    let image_min: f32 = image
        .iter()
        .flatten()
        .copied()
        .reduce(f32::min)
        .ok_or("Image is empty")?;
    let image_max: f32 = image
        .iter()
        .flatten()
        .copied()
        .reduce(f32::max)
        .ok_or("Image is empty")?;

    // normalise image to 0-255.
    let mut image_255_norm_u8: Vec<Vec<u8>> = vec![vec![0u8; cols]; rows];
    for row in 0..rows {
        for col in 0..cols {
            image_255_norm_u8[row][col] =
                ((image[row][col] - image_min) / (image_max - image_min) * 255.0).round() as u8;
        }
    }

    return Ok(image_255_norm_u8);
}

fn load_spm_file(
    file_path: &str,
    channels: Vec<&str>,
) -> Result<SpmFile, Box<dyn std::error::Error>> {
    let mut file = File::open(file_path)?;

    let header_lines_string = read_header(&mut file)?;
    let channel_metadatas = find_channels(header_lines_string)?;
    let mut channel_datas: Vec<ChannelData> = Vec::new();
    let channels_to_load: Vec<&str>;
    if channels == vec!["all"] {
        // update channels to be a list of all the channels
        channels_to_load = channel_metadatas
            .iter()
            .map(|metadata| metadata.name.as_str())
            .collect();
    } else {
        channels_to_load = channels;
    }
    for channel in channels_to_load {
        let channel_metadata = channel_metadatas
            .iter()
            .find(|metadata| metadata.name == channel)
            .ok_or(format!("channel {channel} not found"))?;
        let channel_image_result = get_channel_image(&mut file, channel_metadata);
        match channel_image_result {
            Ok(channel_image) => {
                println!(
                    "loaded channel {} with image size {}x{}",
                    channel, channel_metadata.pixels_x, channel_metadata.pixels_y
                );
                let channel_data = ChannelData {
                    channel_name: channel.to_string(),
                    channel_metadata: channel_metadata.clone(),
                    data: channel_image,
                };
                channel_datas.push(channel_data);
            }
            Err(error) => {
                println!("failed to load channel {}: {}", channel, error);
            }
        }
    }

    let spm_file = SpmFile {
        file_path: file_path.to_string(),
        channels: channel_datas,
    };

    for channel_data in &spm_file.channels {
        println!("saving channel {} as png", channel_data.channel_name);
        save_u8_image_as_png(
            channel_data.data.clone(),
            &format!("output_{}.png", channel_data.channel_name),
        )?;
    }

    return Ok(spm_file);
}

fn save_spm_file_images(spm_file: &SpmFile) -> Result<(), Box<dyn std::error::Error>> {
    for channel_data in &spm_file.channels {
        println!("saving channel {} as png", channel_data.channel_name);
        save_u8_image_as_png(
            channel_data.data.clone(),
            &format!("output_{}.png", channel_data.channel_name),
        )?;
    }
    return Ok(());
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let file_path: &str = "./data/minicircle.spm";
    let channels: Vec<&str> = vec!["all"];
    let spm_file = load_spm_file(file_path, channels)?;
    return Ok(());
}

// notes ==========
// the first channel, zsensor is stated as starting very deep into the file
// before that, is some data outlined in the header, starting at 80960 which is expected
// but lasting for 4194304 bytes
// 4194304 / (1024*1024) = 4 bytes per pixel, if this is an image
// it's apparently a retrace, but there is no channel name? could it be height?
