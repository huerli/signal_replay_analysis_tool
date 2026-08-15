#!/usr/bin/env bash

set -euo pipefail

log_path="/home/service-signal-logs/bg"
station_code="092576403"
output_file=""
with_line_number=0
keywords=()

usage() {
    cat <<'EOF'
用法: extract_station_signal_logs.sh [日志文件或目录] [选项]

选项:
  --sta-code CODE       要提取的 staCode，默认 092576403
  -o, --output FILE     输出文件，默认写入日志目录下的 signal_<staCode>.log
  --contains TEXT       只保留包含关键词的行，可重复使用
  --with-line-number    输出原日志文件名和行号
  -h, --help            显示帮助
EOF
}

while (($# > 0)); do
    case "$1" in
        --sta-code)
            station_code="${2:?--sta-code 缺少参数}"
            shift 2
            ;;
        -o|--output)
            output_file="${2:?--output 缺少参数}"
            shift 2
            ;;
        --contains)
            keywords+=("${2:?--contains 缺少参数}")
            shift 2
            ;;
        --with-line-number)
            with_line_number=1
            shift
            ;;
        -h|--help)
            usage
            exit 0
            ;;
        -* )
            echo "未知选项: $1" >&2
            usage >&2
            exit 2
            ;;
        *)
            log_path="$1"
            shift
            ;;
    esac
done

if [[ -d "$log_path" ]]; then
    output_file="${output_file:-$log_path/signal_${station_code}.log}"
    mapfile -d '' log_files < <(
        find "$log_path" -maxdepth 1 -type f \
            \( -iname '*forward*.log*' -o -iname '*data*.log*' \) \
            ! -name 'signal_*.log' -print0 | sort -z
    )
elif [[ -f "$log_path" ]]; then
    output_file="${output_file:-$(dirname "$log_path")/signal_${station_code}.log}"
    log_files=("$log_path")
else
    echo "日志路径不存在: $log_path" >&2
    exit 1
fi

if ((${#log_files[@]} == 0)); then
    echo "没有找到日志文件: $log_path" >&2
    exit 1
fi

mkdir -p "$(dirname "$output_file")"
: >"$output_file"

keyword_separator=$'\034'
keyword_text=""
for keyword in "${keywords[@]}"; do
    keyword_text+="${keyword}${keyword_separator}"
done

extract_file() {
    local log_file="$1"
    local source_name="$log_file"
    local -a reader

    if [[ ! -r "$log_file" ]]; then
        echo "警告: 日志文件已被轮转或不可读，跳过: $log_file" >&2
        return 0
    fi

    case "$log_file" in
        *.gz) reader=(gzip -cd -- "$log_file") ;;
        *.bz2) reader=(bzip2 -cd -- "$log_file") ;;
        *.xz) reader=(xz -cd -- "$log_file") ;;
        *) reader=(cat -- "$log_file") ;;
    esac

    if ! "${reader[@]}" | LC_ALL=C awk \
        -v station_code="$station_code" \
        -v keywords="$keyword_text" \
        -v separator="$keyword_separator" \
        -v source_name="$source_name" \
        -v show_line_number="$with_line_number" '
            BEGIN {
                keyword_count = split(keywords, keyword_list, separator)
                if (keywords == "") keyword_count = 0
                station_pattern = "(staCode|stationCode):[[:space:]]*" station_code "([[:space:],]|$)"
            }
            $0 ~ station_pattern {
                for (keyword_index = 1; keyword_index <= keyword_count; keyword_index++) {
                    if (index($0, keyword_list[keyword_index]) == 0) next
                }
                if (show_line_number) {
                    print source_name ":" FNR ": " $0
                } else {
                    print
                }
            }
            ' >>"$output_file"; then
        echo "警告: 日志文件读取失败或在扫描时被轮转，跳过: $log_file" >&2
    fi
}

for log_file in "${log_files[@]}"; do
    extract_file "$log_file"
done

matched_count=$(wc -l <"$output_file")
matched_count=${matched_count//[[:space:]]/}

echo "提取完成，扫描 ${#log_files[@]} 个日志文件，共 ${matched_count} 行，输出文件: ${output_file}"
