#ifndef APP_NATIVE_FLAC_PARSER_H_
#define APP_NATIVE_FLAC_PARSER_H_

#import <Foundation/Foundation.h>

typedef NS_ENUM(NSInteger, UNIFlacParseStatus) {
  UNIFlacParseStatusNotFlac = 0,
  UNIFlacParseStatusComplete = 1,
  UNIFlacParseStatusIncomplete = 2,
};

UNIFlacParseStatus UNIParseFlacFile(NSString *filePath, NSString **outTitle, NSString **outArtist,
                                    NSString **outAlbum, NSString **outLyric, NSData **outArtData,
                                    NSInteger *outDuration);
BOOL UNISaveArtworkThumbnail(NSData *artData, NSString *artPath);
void UNIExtractStemFallback(NSString *filePath, NSString **ioTitle, NSString **ioArtist);

#endif  // APP_NATIVE_FLAC_PARSER_H_
