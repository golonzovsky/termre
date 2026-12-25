#include <mupdf/fitz.h>
#include "re.h"
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
static double now(void){struct timespec t;clock_gettime(CLOCK_MONOTONIC,&t);return t.tv_sec*1e3+t.tv_nsec/1e6;}
int main(int argc,char**argv){fz_context*ctx=fz_new_context(NULL,NULL,FZ_STORE_DEFAULT);fz_register_document_handlers(ctx);blood_thread_enter();
 size_t cap=256u<<20;uint8_t*buf=malloc(cap);int32_t d[2];float q[4*64];
 for(int a=1;a<argc;a++){const char*path=argv[a];fz_document*doc=NULL;double t0=now();uint64_t h=re_open((const uint8_t*)path,strlen(path));double t1=now();
  fz_try(ctx)doc=fz_open_document(ctx,path);fz_catch(ctx)doc=NULL;int n=doc?fz_count_pages(ctx,doc):0;double t2=now();if(!h||!doc||n<1){printf("{\"skip\":1}\n");continue;}
  int first=n*3/10,count=n-first<20?n-first:20;
  for(int pass=0;pass<2;pass++)for(int i=0;i<count;i++){int p=first+i;
   double a0=now();int64_t got=re_render(h,p,2.0f,buf,cap,d,2);double a1=now();
   double m=0;fz_try(ctx){fz_pixmap*pix=fz_new_pixmap_from_page_number(ctx,doc,p,fz_scale(2,2),fz_device_rgb(ctx),0);m=now()-a1;fz_drop_pixmap(ctx,pix);}fz_catch(ctx)m=-1;
   double b0=now();re_search(h,p,(const uint8_t*)"the",3,q,256);double b1=now();
   fz_quad fq[64];double sm=0;fz_try(ctx){fz_search_page_number(ctx,doc,p,"the",NULL,fq,64);sm=now()-b1;}fz_catch(ctx)sm=-1;
   printf("{\"book\":%d,\"pass\":%d,\"page\":%d,\"blood\":%.2f,\"mupdf\":%.2f,\"ok\":%d,\"btext\":%.2f,\"mtext\":%.2f,\"bopen\":%.1f,\"mopen\":%.1f}\n",a,pass,p,a1-a0,m,got>0,b1-b0,sm,t1-t0,t2-t1);}
  re_close(h);fz_drop_document(ctx,doc);}
 return 0;}
